//! Segment workers: one connection fetching one byte range at a time.
//!
//! Workers share a [`Table`] of segments. Each segment is owned by at most one
//! worker, which is the only writer of that byte range, so file writes need
//! no lock. When a worker runs out of unassigned segments it steals half of
//! the largest remaining one.

use std::num::NonZeroU32;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use futures::StreamExt;
use governor::DefaultDirectRateLimiter;
use reqwest::StatusCode;
use reqwest::header::{self, HeaderMap, HeaderValue};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::error::{Error, Result};
use crate::event::Event;
use crate::net::{HttpClient, check_url, status_error};
use crate::plan::{ByteRange, split};
use crate::probe::parse_content_range;
use crate::retry::{Backoff, ErrorClass, Retries, classify};
use crate::sink::Sink;
use crate::{EventSender, RefreshHook};

/// One segment of the file.
#[derive(Debug, Clone)]
pub(crate) struct Seg {
    pub start: u64,
    /// Exclusive end. Shrinks when another worker steals the tail.
    pub end: u64,
    /// Bytes `[start, written)` are in the sink.
    pub written: u64,
    /// Bytes `[start, claimed)` were received (some may still be buffered).
    pub claimed: u64,
    pub assigned: bool,
    /// Set by the slow-connection monitor: reconnect this segment.
    pub restart: bool,
    /// Failures in a row without progress.
    pub retries: Retries,
    pub not_before: Option<Instant>,
    pub done_reported: bool,
    /// For the slow-connection monitor.
    pub sample_pos: u64,
    pub slow_since: Option<Instant>,
}

impl Seg {
    pub fn new(start: u64, end: u64, written: u64) -> Self {
        Self {
            start,
            end,
            written,
            claimed: written,
            assigned: false,
            restart: false,
            retries: Retries::default(),
            not_before: None,
            done_reported: written >= end,
            sample_pos: written,
            slow_since: None,
        }
    }

    pub fn complete(&self) -> bool {
        self.written >= self.end
    }
}

#[derive(Debug)]
pub(crate) struct Table {
    pub segs: Vec<Seg>,
    pub total: u64,
}

impl Table {
    pub fn downloaded(&self) -> u64 {
        self.segs.iter().map(|s| s.claimed - s.start).sum()
    }

    pub fn written(&self) -> u64 {
        self.segs.iter().map(|s| s.written - s.start).sum()
    }

    pub fn complete(&self) -> bool {
        self.segs.iter().all(Seg::complete)
    }

    /// True if a new worker would find something to do right now.
    pub fn has_work(&self, steal: bool, min_split: u64) -> bool {
        self.segs.iter().any(|s| !s.assigned && !s.complete())
            || (steal
                && self
                    .segs
                    .iter()
                    .any(|s| s.assigned && split(ByteRange::new(s.claimed, s.end), min_split).is_some()))
    }
}

pub(crate) enum Pick {
    Segment(usize),
    Wait(Duration),
    Done,
}

pub(crate) struct Options {
    /// Most connections this job may use.
    pub max_connections: usize,
    pub stall_timeout: Duration,
    pub write_buffer: usize,
    pub min_split: u64,
    pub steal: bool,
    pub sequential: bool,
    pub backoff: Backoff,
    pub max_refreshes: u32,
}

/// State shared by every task of one job.
pub(crate) struct Ctx {
    pub client: HttpClient,
    pub url: RwLock<(Url, u64)>,
    pub if_range: Option<String>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub table: Mutex<Table>,
    pub sink: Arc<dyn Sink>,
    pub opts: Options,
    pub stop: CancellationToken,
    pub events: Option<EventSender>,
    /// Limits shared with other jobs (the downloader's global limit).
    /// The limit shared by every job of the downloader.
    pub global: Arc<RateSlot>,
    /// This job's own limit, changeable through [`crate::JobControl`].
    pub rate: Arc<RateSlot>,
    pub host_sem: Arc<Semaphore>,
    pub target: AtomicUsize,
    pub active: AtomicUsize,
    pub transferring: AtomicUsize,
    pub received: AtomicU64,
    pub saw_429: AtomicBool,
    pub fatal: Mutex<Option<Error>>,
    pub refresh: Option<RefreshHook>,
    pub refresh_lock: tokio::sync::Mutex<()>,
    pub refreshes: AtomicU32,
}

impl Ctx {
    pub fn emit(&self, e: Event) {
        if let Some(tx) = &self.events {
            let _ = tx.send(e);
        }
    }

    pub fn current_url(&self) -> (Url, u64) {
        self.url.read().expect("url lock").clone()
    }

    /// Records the first fatal error and stops every worker.
    pub fn fail(&self, e: Error) {
        let mut f = self.fatal.lock().expect("fatal lock");
        if f.is_none() {
            *f = Some(e);
        }
        self.stop.cancel();
    }

    /// Retires this worker if there are more workers than the target.
    fn try_retire(&self) -> bool {
        let target = self.target.load(Ordering::Relaxed);
        self.active
            .try_update(Ordering::AcqRel, Ordering::Acquire, |a| {
                (a > target.max(1)).then(|| a - 1)
            })
            .is_ok()
    }

    pub fn pick(&self) -> Pick {
        let mut t = self.table.lock().expect("table lock");
        let now = Instant::now();
        let ready = t
            .segs
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.assigned && !s.complete() && s.not_before.is_none_or(|nb| nb <= now))
            .min_by_key(|(_, s)| s.start)
            .map(|(i, _)| i);
        if let Some(i) = ready {
            let s = &mut t.segs[i];
            s.assigned = true;
            s.claimed = s.written;
            s.sample_pos = s.written;
            s.slow_since = None;
            s.not_before = None;
            return Pick::Segment(i);
        }
        if self.opts.steal && !self.opts.sequential {
            let victim = t
                .segs
                .iter()
                .enumerate()
                .filter(|(_, s)| s.assigned)
                .max_by_key(|(_, s)| s.end - s.claimed)
                .and_then(|(i, s)| {
                    split(ByteRange::new(s.claimed, s.end), self.opts.min_split).map(|parts| (i, parts))
                });
            if let Some((i, (kept, stolen))) = victim {
                t.segs[i].end = kept.end;
                let mut seg = Seg::new(stolen.start, stolen.end, stolen.start);
                seg.assigned = true;
                t.segs.push(seg);
                tracing::trace!(from = i, start = stolen.start, end = stolen.end, "stole work");
                return Pick::Segment(t.segs.len() - 1);
            }
        }
        let wait = t
            .segs
            .iter()
            .filter(|s| !s.assigned && !s.complete())
            .filter_map(|s| s.not_before)
            .min();
        match wait {
            Some(nb) => Pick::Wait(nb.saturating_duration_since(now).max(Duration::from_millis(1))),
            None => Pick::Done,
        }
    }

    fn release(&self, i: usize) {
        let mut t = self.table.lock().expect("table lock");
        let s = &mut t.segs[i];
        s.assigned = false;
        s.restart = false;
        s.claimed = s.written;
    }

    /// Replaces the URL through the refresh hook. `seen_gen` is the URL
    /// generation the failing request used, so concurrent failures refresh once.
    pub async fn refresh_url(&self, seen_gen: u64) -> bool {
        let Some(hook) = &self.refresh else { return false };
        let _guard = self.refresh_lock.lock().await;
        if self.current_url().1 != seen_gen {
            return true; // someone else already refreshed
        }
        if self.refreshes.fetch_add(1, Ordering::Relaxed) >= self.opts.max_refreshes {
            return false;
        }
        let Some(new) = hook().await else { return false };
        let Ok(url) = Url::parse(&new) else { return false };
        if check_url(&url, self.client.policy()).is_err() {
            return false;
        }
        *self.url.write().expect("url lock") = (url, seen_gen + 1);
        self.emit(Event::UrlRefreshed);
        true
    }
}

enum Outcome {
    /// The segment (up to its current end) is written.
    Complete,
    /// Asked to reconnect (slow connection).
    Reconnect,
    /// This worker retired; `active` was already decremented.
    Retired,
}

/// Decrements a counter when dropped.
struct CountGuard<'a>(&'a AtomicUsize);
impl Drop for CountGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Runs one worker until there is no work left, the job stops, or it retires.
/// The caller increments `ctx.active` before spawning.
pub(crate) async fn run(ctx: Arc<Ctx>) {
    loop {
        if ctx.stop.is_cancelled() {
            break;
        }
        if ctx.try_retire() {
            return;
        }
        let permit = tokio::select! {
            _ = ctx.stop.cancelled() => break,
            p = ctx.host_sem.clone().acquire_owned() => match p { Ok(p) => p, Err(_) => break },
        };
        let i = match ctx.pick() {
            Pick::Segment(i) => i,
            Pick::Wait(d) => {
                drop(permit);
                tokio::select! {
                    _ = ctx.stop.cancelled() => break,
                    _ = tokio::time::sleep(d) => continue,
                }
            }
            Pick::Done => break,
        };
        let (url, url_gen) = ctx.current_url();
        let before = ctx.table.lock().expect("table lock").segs[i].written;
        let result = fetch(&ctx, i, &url).await;
        drop(permit);
        let progressed = {
            let mut t = ctx.table.lock().expect("table lock");
            let s = &mut t.segs[i];
            let p = s.written > before;
            if p {
                s.retries.reset();
            }
            p
        };
        ctx.release(i);
        match result {
            Ok(Outcome::Complete) | Ok(Outcome::Reconnect) => {}
            Ok(Outcome::Retired) => return,
            Err(Error::Cancelled) => break,
            Err(e) => match classify(&e) {
                ErrorClass::Retry => {
                    if e.is_too_many_requests() {
                        ctx.saw_429.store(true, Ordering::Relaxed);
                    }
                    // Network failures are retried for a set time, server
                    // errors a set number of times (see `Retries`).
                    let next = {
                        let mut t = ctx.table.lock().expect("table lock");
                        let s = &mut t.segs[i];
                        let next = s.retries.next(&ctx.opts.backoff, &e);
                        if let Some((_, delay)) = next {
                            s.not_before = Some(Instant::now() + delay);
                        }
                        next
                    };
                    let Some((attempt, delay)) = next else {
                        ctx.fail(e);
                        break;
                    };
                    tracing::debug!(segment = i, attempt, ?delay, error = %e, progressed, "retrying segment");
                    ctx.emit(Event::Retrying {
                        attempt,
                        delay,
                        reason: e.to_string(),
                    });
                }
                ErrorClass::Refresh => {
                    if !ctx.refresh_url(url_gen).await {
                        ctx.fail(e);
                        break;
                    }
                }
                ErrorClass::FallbackSingle | ErrorClass::Restart | ErrorClass::Fatal => {
                    ctx.fail(e);
                    break;
                }
            },
        }
    }
    ctx.active.fetch_sub(1, Ordering::AcqRel);
}

/// Whether the response's validators say the file changed since the job
/// began. `None` if they don't tell.
pub(crate) fn file_changed(ctx: &Ctx, h: &HeaderMap) -> Option<bool> {
    let differs = |ours: &Option<String>, name| {
        let theirs = h.get(name)?.to_str().ok()?.trim();
        // The same version may be tagged weak in one response and strong in
        // the next.
        let bare = |t: &str| t.strip_prefix("W/").unwrap_or(t).to_owned();
        Some(bare(ours.as_deref()?) != bare(theirs))
    };
    differs(&ctx.etag, header::ETAG).or_else(|| differs(&ctx.last_modified, header::LAST_MODIFIED))
}

/// Fetches the unwritten part of segment `i`.
async fn fetch(ctx: &Ctx, i: usize, url: &Url) -> Result<Outcome> {
    let (from, to, total) = {
        let t = ctx.table.lock().expect("table lock");
        let s = &t.segs[i];
        (s.written, s.end, t.total)
    };
    if from >= to {
        return Ok(Outcome::Complete);
    }
    let mut headers = HeaderMap::new();
    headers.insert(
        header::RANGE,
        HeaderValue::from_str(&format!("bytes={}-{}", from, to - 1)).expect("ascii"),
    );
    if let Some(v) = ctx
        .if_range
        .as_deref()
        .and_then(|v| HeaderValue::from_str(v).ok())
    {
        headers.insert(header::IF_RANGE, v);
    }
    let (_, resp) = tokio::select! {
        _ = ctx.stop.cancelled() => return Err(Error::Cancelled),
        r = ctx.client.get(url, &headers) => r?,
    };
    match resp.status() {
        StatusCode::PARTIAL_CONTENT => {
            // `If-Range` should rule this out, but it can't be sent with a
            // weak ETag alone, and some servers ignore it.
            if file_changed(ctx, resp.headers()) == Some(true) {
                return Err(Error::SourceChanged);
            }
            let cr = resp
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range);
            match cr {
                Some(cr) if cr.start == from && cr.end == to - 1 && cr.total == Some(total) => {}
                Some(cr) if cr.total.is_some_and(|t| t != total) => return Err(Error::SourceChanged),
                other => {
                    return Err(Error::RangeMismatch(format!(
                        "asked for {from}-{}, got {other:?}",
                        to - 1
                    )));
                }
            }
            if let Some(len) = resp.content_length()
                && len != to - from
            {
                return Err(Error::RangeMismatch(format!(
                    "Content-Length {len} does not match range length {}",
                    to - from
                )));
            }
        }
        StatusCode::OK => {
            // Either If-Range failed (the file changed) or the server ignores
            // ranges. Compare validators to tell which.
            let changed = file_changed(ctx, resp.headers())
                .unwrap_or_else(|| resp.content_length().is_some_and(|l| l != total));
            return Err(if changed {
                Error::SourceChanged
            } else {
                Error::RangesNotHonored
            });
        }
        _ => return Err(status_error(&resp)),
    }
    stream_segment(ctx, i, resp, from).await
}

async fn stream_segment(ctx: &Ctx, i: usize, resp: reqwest::Response, from: u64) -> Result<Outcome> {
    ctx.transferring.fetch_add(1, Ordering::Relaxed);
    let _guard = CountGuard(&ctx.transferring);
    let mut stream = resp.bytes_stream();
    let mut buf: Vec<u8> = Vec::with_capacity(ctx.opts.write_buffer);
    let mut buf_off = from;
    let mut last_flush = Instant::now();
    let stall = ctx.opts.stall_timeout;

    loop {
        let next = tokio::select! {
            biased;
            _ = ctx.stop.cancelled() => {
                flush(ctx, i, &mut buf, &mut buf_off).await?;
                return Err(Error::Cancelled);
            }
            r = tokio::time::timeout(stall, stream.next()) => r,
        };
        let chunk = match next {
            Err(_) => {
                flush(ctx, i, &mut buf, &mut buf_off).await?;
                return Err(Error::Stalled(stall));
            }
            Ok(None) => {
                flush(ctx, i, &mut buf, &mut buf_off).await?;
                let t = ctx.table.lock().expect("table lock");
                let s = &t.segs[i];
                return if s.written >= s.end {
                    Ok(Outcome::Complete)
                } else {
                    Err(Error::BodyEndedEarly {
                        expected: s.end - s.written,
                    })
                };
            }
            Ok(Some(Err(e))) => {
                flush(ctx, i, &mut buf, &mut buf_off).await?;
                return Err(Error::from_reqwest(e));
            }
            Ok(Some(Ok(c))) => c,
        };
        // Wait for the speed limit before counting the bytes, so progress
        // and speed show what the limit lets through. Counting first made a
        // limited download look faster than its limit while chunks queued.
        let want = {
            let t = ctx.table.lock().expect("table lock");
            let s = &t.segs[i];
            (chunk.len() as u64).min(s.end - s.claimed) as usize
        };
        // Stopping must not wait for a slow limit.
        tokio::select! {
            biased;
            _ = ctx.stop.cancelled() => {
                flush(ctx, i, &mut buf, &mut buf_off).await?;
                return Err(Error::Cancelled);
            }
            _ = throttle(&ctx.global, &ctx.rate, want) => {}
        }
        // Another worker may have taken over the tail of this segment while
        // we waited, so check the end again before claiming.
        let (take, reached_end, restart) = {
            let mut t = ctx.table.lock().expect("table lock");
            let s = &mut t.segs[i];
            let take = (want as u64).min(s.end.saturating_sub(s.claimed)) as usize;
            s.claimed += take as u64;
            (take, s.claimed >= s.end, s.restart)
        };
        ctx.received.fetch_add(take as u64, Ordering::Relaxed);
        buf.extend_from_slice(&chunk[..take]);
        // Flush on size, and on time so a slow connection's bytes still
        // reach the disk (and the next state save) within about a second.
        if buf.len() >= ctx.opts.write_buffer || reached_end || last_flush.elapsed() >= FLUSH_EVERY {
            flush(ctx, i, &mut buf, &mut buf_off).await?;
            last_flush = Instant::now();
        }
        if reached_end {
            return Ok(Outcome::Complete);
        }
        if restart {
            flush(ctx, i, &mut buf, &mut buf_off).await?;
            return Ok(Outcome::Reconnect);
        }
        if ctx.try_retire() {
            flush(ctx, i, &mut buf, &mut buf_off).await?;
            return Ok(Outcome::Retired);
        }
    }
}

/// Longest time received bytes may sit in a worker's buffer.
const FLUSH_EVERY: Duration = Duration::from_millis(500);

/// Writes the buffer at its offset on a blocking thread, then marks the bytes
/// as written. Only written bytes ever count as done.
async fn flush(ctx: &Ctx, i: usize, buf: &mut Vec<u8>, off: &mut u64) -> Result<()> {
    if buf.is_empty() {
        return Ok(());
    }
    let data = std::mem::take(buf);
    let sink = ctx.sink.clone();
    let offset = *off;
    let (data, res) = tokio::task::spawn_blocking(move || {
        let r = sink.write_at(offset, &data);
        (data, r)
    })
    .await
    .map_err(|e| Error::Internal(format!("writer task failed: {e}")))?;
    res?;
    let n = data.len() as u64;
    *off += n;
    ctx.table.lock().expect("table lock").segs[i].written = *off;
    *buf = data;
    buf.clear();
    Ok(())
}

/// Bytes requested from a limiter at once. Every limiter's burst is at least
/// this large, so a single request can always be satisfied.
const LIMIT_STEP: u32 = 16 * 1024;

/// A speed limit, of one job or shared by all, which can be changed while
/// downloads run.
///
/// Workers ask the slot for the current limiter before every small step, so
/// a new limit takes effect within one step and no connection is dropped.
#[derive(Default)]
pub(crate) struct RateSlot(RwLock<Option<Arc<DefaultDirectRateLimiter>>>);

impl RateSlot {
    /// Sets the limit in bytes per second; `None` removes it.
    pub fn set(&self, rate: Option<NonZeroU32>) {
        *self.0.write().expect("rate lock") = rate.map(make_limiter);
    }

    fn get(&self) -> Option<Arc<DefaultDirectRateLimiter>> {
        self.0.read().expect("rate lock").clone()
    }

    async fn wait(&self, n: usize) {
        let mut left = n as u32;
        while left > 0 {
            let step = left.min(LIMIT_STEP);
            // Looked up for every step: the limit may have just changed.
            let Some(lim) = self.get() else { return };
            let _ = lim.until_n_ready(NonZeroU32::new(step).expect("nonzero")).await;
            left -= step;
        }
    }
}

/// Waits until the shared limit and the job's own limit allow `n` more
/// bytes.
pub(crate) async fn throttle(global: &RateSlot, rate: &RateSlot, n: usize) {
    global.wait(n).await;
    rate.wait(n).await;
}

/// A token bucket in bytes per second.
///
/// The bucket holds half a second of tokens (at least one [`LIMIT_STEP`]) and
/// starts empty. A full bucket at the start would let every download, and
/// every resume after a speed change, begin with a burst well above the
/// limit, which makes a just-set limit look ignored. A much smaller bucket
/// loses capacity at low limits: tokens that arrive while all connections
/// are waiting would be dropped instead of saved.
pub fn make_limiter(bytes_per_sec: NonZeroU32) -> Arc<DefaultDirectRateLimiter> {
    use governor::Quota;
    let burst = NonZeroU32::new((bytes_per_sec.get() / 2).max(LIMIT_STEP)).expect("nonzero");
    let lim = governor::RateLimiter::direct(Quota::per_second(bytes_per_sec).allow_burst(burst));
    // Drain it: tokens then arrive at the set rate from the first byte.
    let _ = lim.check_n(burst);
    Arc::new(lim)
}
