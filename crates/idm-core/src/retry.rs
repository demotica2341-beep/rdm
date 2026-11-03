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
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            base: Duration::from_millis(500),
            cap: Duration::from_secs(30),
            max_attempts: 8,
            max_retry_after: Duration::from_secs(300),
        }
    }
}

impl Backoff {
    /// Delay before retry number `attempt` (1 = first retry).
    ///
    /// Uses "equal jitter": half the exponential delay is fixed, the other half
    /// is random, so retries spread out without collapsing to zero.
    pub fn delay(&self, attempt: u32, retry_after: Option<Duration>) -> Duration {
        let exp = self
            .base
            .saturating_mul(
                1u32.checked_shl(attempt.saturating_sub(1).min(31))
                    .unwrap_or(u32::MAX),
            )
            .min(self.cap);
        let half = exp / 2;
        let jitter = half.mul_f64(rand::random::<f64>());
        let computed = half + jitter;
        match retry_after {
            Some(ra) => ra.min(self.max_retry_after).max(computed),
            None => computed,
        }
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
