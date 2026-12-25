//! Orchestrates one download: probe, choose a name, resume or start fresh,
//! run workers, save state, verify, and finish.

mod segmented;
mod single;

use segmented::run_segmented;
use single::run_single;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use futures::StreamExt;
use sha2::{Digest, Sha256};
use tokio::task::JoinSet;
use url::Url;

use crate::error::{Error, Result};
use crate::event::{Event, Progress};
use crate::net::{check_url, redact, status_error};
use crate::plan::{plan, plan_fixed};
use crate::probe::{ProbeResult, name_from_url, probe};
use crate::retry::{ErrorClass, Retries, classify};
use crate::sink::{LocalFile, Sink, canonical_dir, part_path, path_in_dir, sanitize_filename, unique_name};
use crate::state::{STATE_VERSION, SegmentState, State, state_path, url_id};
use crate::worker::{self, Ctx, Options, Seg, Table};
use crate::{Config, EventSender, Inner, JobControl, Request};

struct Env<'a> {
    inner: &'a Inner,
    /// `inner.client` plus this request's own headers.
    client: crate::net::HttpClient,
    req: &'a Request,
    events: &'a Option<EventSender>,
    control: &'a JobControl,
    dir: PathBuf,
    sha256: Option<[u8; 32]>,
}

impl Env<'_> {
    fn cfg(&self) -> &Config {
        &self.inner.cfg
    }

    /// The most connections this job may use.
    fn max_connections(&self) -> usize {
        let max = self.cfg().max_connections;
        self.req.max_connections.map_or(max, |m| m.min(max)).max(1)
    }

    fn emit(&self, e: Event) {
        if let Some(tx) = self.events {
            let _ = tx.send(e);
        }
    }

    /// The error for a user-requested stop.
    fn stopped(&self, downloaded: u64) -> Error {
        if self.control.is_cancel() {
            self.emit(Event::Cancelled);
            Error::Cancelled
        } else {
            self.emit(Event::Paused { downloaded });
            Error::Paused
        }
    }
}

pub(crate) async fn run(
    inner: Arc<Inner>,
    req: Request,
    events: Option<EventSender>,
    control: JobControl,
) -> Result<PathBuf> {
    let res = run_inner(&inner, &req, &events, &control).await;
    match &res {
        Ok(_) | Err(Error::Paused) | Err(Error::Cancelled) => {}
        Err(e) => {
            tracing::warn!(error = %e, "download failed");
            if let Some(tx) = &events {
                let _ = tx.send(Event::Failed { error: e.to_string() });
            }
        }
    }
    res
}

async fn run_inner(
    inner: &Inner,
    req: &Request,
    events: &Option<EventSender>,
    control: &JobControl,
) -> Result<PathBuf> {
    let url = Url::parse(&req.url).map_err(|e| Error::InvalidUrl(e.to_string()))?;
    check_url(&url, inner.client.policy())?;
    let client = inner
        .client
        .with_extra(crate::net::ExtraHeaders::new(&req.headers, &url)?);
    let sha256 = req.sha256.as_deref().map(parse_sha256).transpose()?;
    // The request's limit is where the job starts; `JobControl` can change
    // it from then on.
    control.rate.set(req.rate_limit);
    std::fs::create_dir_all(&req.dest_dir)?;
    let dir = canonical_dir(&req.dest_dir)?;
    let env = Env {
        inner,
        client,
        req,
        events,
        control,
        dir,
        sha256,
    };
    tracing::info!(url = %redact(&url), "download starting");

    let mut restarts = 0;
    let mut force_single = false;
    loop {
        let probe = probe_with_retries(&env, &url).await?;
        match attempt(&env, &url, &probe, force_single).await {
            Err(Error::SourceChanged) if restarts < env.cfg().max_source_restarts => {
                restarts += 1;
                env.emit(Event::Restarted {
                    reason: "the file changed on the server".into(),
                });
            }
            Err(Error::RangesNotHonored) if !force_single => {
                force_single = true;
                env.emit(Event::FallbackSingleStream {
                    reason: "the server ignored a range request".into(),
                });
            }
            other => return other,
        }
    }
}

async fn probe_with_retries(env: &Env<'_>, url: &Url) -> Result<ProbeResult> {
    let backoff = &env.cfg().backoff;
    let mut url = url.clone();
    // The first request is limited by count even for network errors: a
    // mistyped or dead address should fail in seconds, not after the long
    // outage allowance a download in progress gets.
    let mut attempt = 0;
    let mut refreshes = 0;
    loop {
        let r = tokio::select! {
            _ = env.control.token().cancelled() => return Err(env.stopped(0)),
            r = probe(&env.client, &url) => r,
        };
        let e = match r {
            Ok(p) => return Ok(p),
            Err(e) => e,
        };
        match classify(&e) {
            ErrorClass::Retry => {
                attempt += 1;
                if attempt >= backoff.max_attempts {
                    return Err(e);
                }
                let delay = backoff.delay(attempt, e.retry_after());
                env.emit(Event::Retrying {
                    attempt,
                    delay,
                    reason: e.to_string(),
                });
                tokio::select! {
                    _ = env.control.token().cancelled() => return Err(env.stopped(0)),
                    _ = tokio::time::sleep(delay) => {}
                }
            }
            ErrorClass::Refresh
                if env.req.refresh_url.is_some() && refreshes < env.cfg().max_url_refreshes =>
            {
                refreshes += 1;
                let hook = env.req.refresh_url.as_ref().expect("checked");
                let Some(new) = hook().await else { return Err(e) };
                url = Url::parse(&new).map_err(|e| Error::InvalidUrl(e.to_string()))?;
                check_url(&url, env.client.policy())?;
                env.emit(Event::UrlRefreshed);
            }
            _ => return Err(e),
        }
    }
}

async fn attempt(env: &Env<'_>, url: &Url, probe: &ProbeResult, force_single: bool) -> Result<PathBuf> {
    if let (Some(size), Some(limit)) = (probe.size, env.cfg().max_file_size)
        && size > limit
    {
        return Err(Error::FileTooLarge { size, limit });
    }
    let raw = env
        .req
        .file_name
        .clone()
        .or_else(|| probe.disposition_name.clone())
        .or_else(|| name_from_url(&probe.final_url))
        .or_else(|| name_from_url(url))
        .unwrap_or_else(|| "download".into());
    let base = sanitize_filename(&raw);
    let segmented = probe.ranges && probe.size.is_some_and(|s| s > 0) && !force_single;
    let (name, resume) = choose_name(env, &base, probe, segmented)?;
    let final_path = path_in_dir(&env.dir, &name)?;

    if segmented {
        run_segmented(env, probe, &name, &final_path, resume).await
    } else {
        run_single(env, probe, &name, &final_path).await
    }
}

/// Decides the file name and whether saved progress can be reused.
fn choose_name(
    env: &Env<'_>,
    base: &str,
    probe: &ProbeResult,
    segmented: bool,
) -> Result<(String, Option<State>)> {
    let base_path = path_in_dir(&env.dir, base)?;
    let part = part_path(&base_path);
    let sp = state_path(&part);
    if sp.exists() {
        let saved = State::try_load(&sp).map_err(|e| {
            Error::Io(std::io::Error::new(
                e.kind(),
                format!("can't read the saved progress {}: {e}", sp.display()),
            ))
        })?;
        match saved {
            Some(s) if s.url_id == url_id(&env.req.url) => {
                if segmented && resumable(&s, base, probe, &part) {
                    return Ok((base.to_owned(), Some(s)));
                }
                env.emit(Event::Restarted {
                    reason: "saved progress does not match the file on the server".into(),
                });
                discard_files(&part, &sp);
            }
            // A different link to the same file: a fresh link from the
            // website after the old one expired. Same name, same size and a
            // matching validator prove it's the same file, so continue it.
            // The state is rewritten with the new link's identity.
            Some(s) if segmented && resumable(&s, base, probe, &part) => {
                tracing::info!("continuing a partial download with a new link");
                return Ok((base.to_owned(), Some(s)));
            }
            Some(_) => {} // another download's state; leave it alone
            None => {
                env.emit(Event::Restarted {
                    reason: "the saved state was unreadable".into(),
                });
                discard_files(&part, &sp);
            }
        }
    }
    Ok((unique_name(&env.dir, base)?, None))
}

fn resumable(s: &State, base: &str, probe: &ProbeResult, part: &Path) -> bool {
    let strong = |e: &Option<String>| e.as_deref().filter(|e| !e.starts_with("W/")).map(str::to_owned);
    let validators_match = match (strong(&s.etag), strong(&probe.etag)) {
        (Some(a), Some(b)) => a == b,
        _ => match (&s.last_modified, &probe.last_modified) {
            (Some(a), Some(b)) => a == b,
            // Without a validator we cannot prove the file is the same one,
            // and mixing two versions is worse than starting over.
            _ => false,
        },
    };
    validators_match
        && s.file_name == base
        && probe.size == Some(s.total_size)
        && std::fs::metadata(part).is_ok_and(|m| m.len() == s.total_size)
}

fn discard_files(part: &Path, sp: &Path) {
    let _ = std::fs::remove_file(part);
    State::remove(sp);
}

fn make_ctx(
    env: &Env<'_>,
    probe: &ProbeResult,
    sink: Arc<LocalFile>,
    table: Table,
    target: usize,
) -> Arc<Ctx> {
    let cfg = env.cfg();
    // A connection cap goes by the site the user named; without one, the
    // limit is per server actually sending the file.
    let host_sem = match (env.req.max_connections, Url::parse(&env.req.url)) {
        (Some(_), Ok(site)) => env.inner.host_semaphore(&site, Some(env.max_connections())),
        _ => env.inner.host_semaphore(&probe.final_url, None),
    };
    Arc::new(Ctx {
        client: env.client.clone(),
        url: RwLock::new((probe.final_url.clone(), 0)),
        if_range: probe.if_range().map(str::to_owned),
        etag: probe.etag.clone(),
        last_modified: probe.last_modified.clone(),
        table: Mutex::new(table),
        sink,
        opts: Options {
            max_connections: env.max_connections(),
            stall_timeout: cfg.stall_timeout,
            write_buffer: cfg.write_buffer.max(4096),
            min_split: cfg.min_segment_size.max(1),
            steal: cfg.work_stealing,
            sequential: env.req.sequential,
            backoff: cfg.backoff.clone(),
            max_refreshes: cfg.max_url_refreshes,
        },
        stop: env.control.token().child_token(),
        events: env.events.clone(),
        global: env.inner.global_rate.clone(),
        rate: env.control.rate.clone(),
        host_sem,
        target: AtomicUsize::new(target),
        active: AtomicUsize::new(0),
        transferring: AtomicUsize::new(0),
        received: AtomicU64::new(0),
        saw_429: AtomicBool::new(false),
        fatal: Mutex::new(None),
        refresh: env.req.refresh_url.clone(),
        refresh_lock: tokio::sync::Mutex::new(()),
        refreshes: AtomicU32::new(0),
    })
}

fn check_disk(dir: &Path, needed: u64) -> Result<()> {
    let available = fs4::available_space(dir)?;
    if available < needed {
        return Err(Error::InsufficientDisk { needed, available });
    }
    Ok(())
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| Error::Internal(format!("blocking task failed: {e}")))?
}

/// Verifies size and checksum, renames `.part` to the final name, removes
/// the state file. On a verification failure all partial data is removed.
async fn finish(env: &Env<'_>, sink: Arc<LocalFile>, total: u64, sp: &Path) -> Result<PathBuf> {
    let sha = env.sha256;
    let s = sink.clone();
    let res = blocking(move || {
        s.sync()?;
        let len = s.size()?;
        if len != total {
            return Err(Error::SizeMismatch {
                expected: total,
                actual: len,
            });
        }
        if let Some(expected) = sha {
            let actual = sha256_of(s.reader()?)?;
            if actual != expected {
                return Err(Error::ChecksumMismatch {
                    expected: hex::encode(expected),
                    actual: hex::encode(actual),
                });
            }
        }
        Ok(s.commit()?)
    })
    .await;
    match res {
        Ok(path) => {
            State::remove(sp);
            env.emit(Event::Finished {
                path: path.clone(),
                bytes: total,
            });
            tracing::info!(path = %path.display(), bytes = total, "download finished");
            Ok(path)
        }
        Err(e) => {
            let _ = sink.discard();
            State::remove(sp);
            Err(e)
        }
    }
}

fn sha256_of(mut r: Box<dyn Read + Send>) -> std::io::Result<[u8; 32]> {
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().into())
}

fn parse_sha256(s: &str) -> Result<[u8; 32]> {
    let bytes = hex::decode(s.trim()).map_err(|e| Error::InvalidChecksum(e.to_string()))?;
    bytes
        .try_into()
        .map_err(|_| Error::InvalidChecksum("SHA-256 must be 64 hex digits".into()))
}

/// Snapshots the table, syncs data, then writes the state. The snapshot is
/// taken first, so every byte it counts was written before the sync.
async fn save(ctx: &Arc<Ctx>, state: &mut State, sp: &Path) -> Result<()> {
    let mut segs: Vec<SegmentState> = ctx
        .table
        .lock()
        .expect("table lock")
        .segs
        .iter()
        .map(|s| SegmentState {
            start: s.start,
            end: s.end,
            done: s.written - s.start,
        })
        .collect();
    segs.sort_by_key(|s| s.start);
    state.segments = segs;
    let st = state.clone();
    let sink = ctx.sink.clone();
    let sp = sp.to_owned();
    blocking(move || {
        sink.sync()?;
        st.save_atomic(&sp)?;
        Ok(())
    })
    .await
}

/// The current speed: bytes over the last [`SPEED_WINDOW`].
///
/// Connections sharing a speed limit take turns in short bursts, so the
/// bytes of any quarter second swing between none and several times the
/// limit. A speed over a few seconds shows the steady rate the limit lets
/// through; an average of quarter-second rates (as before) did not.
pub(crate) struct Speedo {
    samples: std::collections::VecDeque<(Instant, u64)>,
}

/// How far back [`Speedo`] looks.
pub(crate) const SPEED_WINDOW: Duration = Duration::from_secs(3);

impl Speedo {
    pub(crate) fn new(start: u64) -> Self {
        Self::starting_at(start, Instant::now())
    }

    fn starting_at(start: u64, at: Instant) -> Self {
        Self {
            samples: std::collections::VecDeque::from([(at, start)]),
        }
    }

    pub(crate) fn update(&mut self, now_bytes: u64) -> f64 {
        self.update_at(now_bytes, Instant::now())
    }

    fn update_at(&mut self, now_bytes: u64, now: Instant) -> f64 {
        self.samples.push_back((now, now_bytes));
        // Keep one sample at least a window old, and none older than that.
        while self.samples.len() > 2 && now.duration_since(self.samples[1].0) >= SPEED_WINDOW {
            self.samples.pop_front();
        }
        let (t0, b0) = self.samples[0];
        let dt = now.duration_since(t0).as_secs_f64();
        if dt <= 0.0 {
            return 0.0;
        }
        now_bytes.saturating_sub(b0) as f64 / dt
    }
}

#[cfg(test)]
mod speedo_tests {
    use super::*;

    #[test]
    fn bursts_average_out_to_the_steady_rate() {
        // 1 MiB/s delivered as 1 MiB every second in one quarter-second
        // burst: every reading after the first window is close to 1 MiB/s.
        let t0 = Instant::now();
        let mut s = Speedo::starting_at(0, t0);
        let mut bytes = 0u64;
        for tick in 1..=40u64 {
            if tick % 4 == 0 {
                bytes += 1 << 20;
            }
            let v = s.update_at(bytes, t0 + Duration::from_millis(250 * tick));
            if tick > 16 {
                let mib = v / f64::from(1 << 20);
                assert!((0.75..=1.34).contains(&mib), "tick {tick}: {mib:.2} MiB/s");
            }
        }
    }

    #[test]
    fn a_new_rate_shows_within_the_window() {
        let t0 = Instant::now();
        let mut s = Speedo::starting_at(0, t0);
        let mut v = 0.0;
        for tick in 1..=40u64 {
            // 4 MiB/s for 5 s, then 1 MiB/s.
            let bytes = if tick <= 20 {
                tick * (1 << 20)
            } else {
                20 * (1 << 20) + (tick - 20) * (256 << 10)
            };
            v = s.update_at(bytes, t0 + Duration::from_millis(250 * tick));
        }
        assert!((v / f64::from(1 << 20) - 1.0).abs() < 0.01, "{v}");
        // The window holds about three seconds of samples, not all of them.
        assert!(s.samples.len() <= 14, "{}", s.samples.len());
    }
}
