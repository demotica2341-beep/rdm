//! Backoff with jitter and error classification.

use std::time::{Duration, SystemTime};

use crate::error::Error;

/// Exponential backoff with jitter.
#[derive(Debug, Clone)]
pub struct Backoff {
    /// Delay before the first retry (before jitter).
    pub base: Duration,
    /// Upper bound for any computed delay.
    pub cap: Duration,
    /// Attempts allowed per unit of work, counting the first try.
    pub max_attempts: u32,
    /// Upper bound for a server-supplied `Retry-After`, so a hostile server
    /// cannot park the download forever.
    pub max_retry_after: Duration,
    /// How long network failures (no connection, stalled, cut off) are
    /// retried before giving up. They are judged by time, not by count: a
    /// router restart or a Wi-Fi drop fails many attempts in a row within a
    /// minute or two and then goes away by itself.
    pub network_retry_for: Duration,
    /// Upper bound for the delay between retries of network failures.
    pub network_cap: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            base: Duration::from_millis(500),
            cap: Duration::from_secs(30),
            max_attempts: 8,
            max_retry_after: Duration::from_secs(300),
            network_retry_for: Duration::from_secs(30 * 60),
            network_cap: Duration::from_secs(60),
        }
    }
}

impl Backoff {
    /// Delay before retry number `attempt` (1 = first retry).
    ///
    /// Uses "equal jitter": half the exponential delay is fixed, the other half
    /// is random, so retries spread out without collapsing to zero.
    pub fn delay(&self, attempt: u32, retry_after: Option<Duration>) -> Duration {
        self.delay_capped(attempt, retry_after, self.cap)
    }

    fn delay_capped(&self, attempt: u32, retry_after: Option<Duration>, cap: Duration) -> Duration {
        let exp = self
            .base
            .saturating_mul(
                1u32.checked_shl(attempt.saturating_sub(1).min(31))
                    .unwrap_or(u32::MAX),
            )
            .min(cap);
        let half = exp / 2;
        let jitter = half.mul_f64(rand::random::<f64>());
        let computed = half + jitter;
        match retry_after {
            Some(ra) => ra.min(self.max_retry_after).max(computed),
            None => computed,
        }
    }
}

/// Failures of the connection itself, as opposed to an answer from the
/// server. These usually mean the network is down for a while.
pub fn is_network(err: &Error) -> bool {
    matches!(
        err,
        Error::Network(_) | Error::Stalled(_) | Error::BodyEndedEarly { .. }
    )
}

/// Failures in a row for one unit of work (a segment, the probe, a single
/// stream), and the decision whether to try again.
#[derive(Debug, Clone, Default)]
pub struct Retries {
    /// All failures in a row; sets the backoff delay.
    streak: u32,
    /// Failures in a row that were answers from the server (5xx, 429, bad
    /// range). Limited by count.
    server: u32,
    /// When the current run of failures began. Limits network failures.
    since: Option<std::time::Instant>,
}

impl Retries {
    /// Progress was made: the next failure starts a new run.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Records a retryable failure. Returns the attempt number and the delay
    /// before the next try, or `None` to give up.
    pub fn next(&mut self, b: &Backoff, err: &Error) -> Option<(u32, Duration)> {
        self.streak += 1;
        let since = *self.since.get_or_insert_with(std::time::Instant::now);
        if is_network(err) {
            if since.elapsed() >= b.network_retry_for {
                return None;
            }
            let delay = b.delay_capped(self.streak, None, b.network_cap);
            return Some((self.streak, delay));
        }
        self.server += 1;
        if self.server >= b.max_attempts {
            return None;
        }
        Some((self.streak, b.delay(self.server, err.retry_after())))
    }
}

/// What to do about a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorClass {
    /// Transient; retry the same unit of work after a backoff.
    Retry,
    /// The signed link probably expired; refresh the URL if possible.
    Refresh,
    /// The server ignores ranges; switch to a single stream.
    FallbackSingle,
    /// The file on the server changed; start over from zero.
    Restart,
    /// Give up.
    Fatal,
}

/// Classifies an error into the action the engine should take.
pub fn classify(err: &Error) -> ErrorClass {
    match err {
        Error::Network(_) | Error::Stalled(_) | Error::BodyEndedEarly { .. } | Error::RangeMismatch(_) => {
            ErrorClass::Retry
        }
        Error::HttpStatus {
            status: 408 | 425 | 429 | 500..=599,
            ..
        } => ErrorClass::Retry,
        Error::LinkExpired(_) => ErrorClass::Refresh,
        Error::RangesNotHonored => ErrorClass::FallbackSingle,
        Error::SourceChanged => ErrorClass::Restart,
        _ => ErrorClass::Fatal,
    }
}

/// Parses a `Retry-After` header: either delta-seconds or an HTTP date.
pub fn parse_retry_after(value: &str, now: SystemTime) -> Option<Duration> {
    let value = value.trim();
    if let Ok(secs) = value.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    let when = httpdate::parse_http_date(value).ok()?;
    Some(when.duration_since(now).unwrap_or(Duration::ZERO))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_grows_and_is_capped() {
        let b = Backoff::default();
        for attempt in 1..40 {
            let d = b.delay(attempt, None);
            let exp = (b.base * 2u32.saturating_pow(attempt - 1)).min(b.cap);
            assert!(d >= exp / 2 && d <= exp, "attempt {attempt}: {d:?} vs {exp:?}");
        }
        assert!(b.delay(30, None) <= b.cap);
    }

    #[test]
    fn network_failures_are_limited_by_time_and_server_errors_by_count() {
        let b = Backoff {
            base: Duration::from_millis(1),
            cap: Duration::from_millis(2),
            max_attempts: 3,
            network_retry_for: Duration::from_millis(60),
            network_cap: Duration::from_millis(2),
            ..Backoff::default()
        };
        let stalled = Error::Stalled(Duration::from_secs(1));
        let busy = Error::HttpStatus {
            status: 503,
            retry_after: None,
        };

        // Far more network failures than `max_attempts`, all retried...
        let mut r = Retries::default();
        for _ in 0..20 {
            assert!(r.next(&b, &stalled).is_some());
        }
        // ...until they have gone on for `network_retry_for`.
        std::thread::sleep(Duration::from_millis(70));
        assert!(r.next(&b, &stalled).is_none());

        // Server errors: the third in a row gives up, as before.
        let mut r = Retries::default();
        assert!(r.next(&b, &busy).is_some());
        assert!(r.next(&b, &busy).is_some());
        assert!(r.next(&b, &busy).is_none());

        // An outage before them doesn't use up the server-error allowance.
        let mut r = Retries::default();
        for _ in 0..10 {
            r.next(&b, &stalled);
        }
        assert!(r.next(&b, &busy).is_some());

        // Progress starts the clock again.
        let mut r = Retries::default();
        r.next(&b, &stalled);
        std::thread::sleep(Duration::from_millis(70));
        r.reset();
        assert!(r.next(&b, &stalled).is_some());
    }

    #[test]
    fn retry_after_is_honored_but_bounded() {
        let b = Backoff::default();
        assert!(b.delay(1, Some(Duration::from_secs(7))) >= Duration::from_secs(7));
        assert_eq!(b.delay(1, Some(Duration::from_secs(99_999))), b.max_retry_after);
    }

    #[test]
    fn parses_retry_after_forms() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        assert_eq!(parse_retry_after("120", now), Some(Duration::from_secs(120)));
        let later = httpdate::fmt_http_date(now + Duration::from_secs(30));
        assert_eq!(parse_retry_after(&later, now), Some(Duration::from_secs(30)));
        let earlier = httpdate::fmt_http_date(now - Duration::from_secs(30));
        assert_eq!(parse_retry_after(&earlier, now), Some(Duration::ZERO));
        assert_eq!(parse_retry_after("soon", now), None);
    }

    #[test]
    fn classification() {
        let st = |s| Error::HttpStatus {
            status: s,
            retry_after: None,
        };
        assert_eq!(classify(&st(503)), ErrorClass::Retry);
        assert_eq!(classify(&st(429)), ErrorClass::Retry);
        assert_eq!(classify(&st(400)), ErrorClass::Fatal);
        assert_eq!(classify(&Error::NotFound(404)), ErrorClass::Fatal);
        assert_eq!(classify(&Error::LinkExpired(403)), ErrorClass::Refresh);
        assert_eq!(classify(&Error::RangesNotHonored), ErrorClass::FallbackSingle);
        assert_eq!(classify(&Error::SourceChanged), ErrorClass::Restart);
        assert_eq!(
            classify(&Error::Stalled(Duration::from_secs(1))),
            ErrorClass::Retry
        );
    }
}
