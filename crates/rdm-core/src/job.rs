//! Orchestrates one download: probe, choose a name, resume or start fresh,
//! run workers, save state, verify, and finish.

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
        match State::load(&sp) {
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
    let mut limiters = Vec::new();
    if let Some(l) = &env.inner.global_limiter {
        limiters.push(l.clone());
    }
    if let Some(rate) = env.req.rate_limit {
        limiters.push(worker::make_limiter(rate));
    }
    Arc::new(Ctx {
        client: env.client.clone(),
        url: RwLock::new((probe.final_url.clone(), 0)),
        if_range: probe.if_range().map(str::to_owned),
        etag: probe.etag.clone(),
        last_modified: probe.last_modified.clone(),
        table: Mutex::new(table),
        sink,
        opts: Options {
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
        limiters,
        host_sem: env.inner.host_semaphore(&probe.final_url),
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

async fn run_segmented(
    env: &Env<'_>,
    probe: &ProbeResult,
    name: &str,
    final_path: &Path,
    resume: Option<State>,
) -> Result<PathBuf> {
    let cfg = env.cfg();
    let total = probe.size.expect("segmented mode needs a size");
    let part = part_path(final_path);
    let sp = state_path(&part);
    let resuming = resume.is_some();

    let segs: Vec<Seg> = match &resume {
        Some(s) => s
            .segments
            .iter()
            .map(|g| Seg::new(g.start, g.end, g.start + g.done))
            .collect(),
        None => {
            let ranges = if env.req.sequential {
                plan_fixed(total, cfg.min_segment_size.max(1))
            } else {
                let n = env.req.connections.unwrap_or(cfg.connections);
                plan(
                    total,
                    n.clamp(1, cfg.max_connections.max(1)),
                    cfg.min_segment_size,
                )
            };
            ranges
                .into_iter()
                .map(|r| Seg::new(r.start, r.end, r.start))
                .collect()
        }
    };
    if !resuming && cfg.check_disk_space {
        check_disk(&env.dir, total)?;
    }
    let sink = Arc::new(LocalFile::open(final_path, !resuming)?);
    if !resuming {
        let s = sink.clone();
        blocking(move || Ok(s.set_len(total)?)).await?;
    }
    let mut state = State {
        version: STATE_VERSION,
        url_id: url_id(&env.req.url),
        url: Url::parse(&env.req.url).map(|u| redact(&u)).unwrap_or_default(),
        final_url: redact(&probe.final_url),
        etag: probe.etag.clone(),
        last_modified: probe.last_modified.clone(),
        total_size: total,
        file_name: name.to_owned(),
        segments: Vec::new(),
    };
    let table = Table { segs, total };
    let resumed_from = table.written();
    let seg_count = table.segs.len();
    let connections = env
        .req
        .connections
        .unwrap_or(cfg.connections)
        .clamp(1, cfg.max_connections.max(1));
    let ctx = make_ctx(env, probe, sink.clone(), table, connections);
    save(&ctx, &mut state, &sp).await?;

    env.emit(Event::Started {
        file_name: name.to_owned(),
        total: Some(total),
        segments: seg_count,
        resumed_from,
        ranges: true,
    });
    if resuming {
        tracing::info!(resumed_from, total, "resuming");
    }

    monitor(&ctx, cfg, &mut state, &sp, Some(total)).await;

    let fatal = ctx.fatal.lock().expect("fatal lock").take();
    if env.control.token().is_cancelled() {
        save(&ctx, &mut state, &sp).await?;
        let written = ctx.table.lock().expect("table lock").written();
        let err = env.stopped(written);
        if matches!(err, Error::Cancelled) {
            let _ = sink.discard();
            State::remove(&sp);
        }
        return Err(err);
    }
    if let Some(e) = fatal {
        if matches!(e, Error::SourceChanged | Error::RangesNotHonored) {
            let _ = sink.discard();
            State::remove(&sp);
        } else {
            // Keep partial data so a later attempt can resume.
            let _ = save(&ctx, &mut state, &sp).await;
        }
        return Err(e);
    }
    if !ctx.table.lock().expect("table lock").complete() {
        return Err(Error::Internal(
            "workers stopped before the file was complete".into(),
        ));
    }
    let path = finish(env, sink, total, &sp).await?;
    Ok(path)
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

/// Exponentially smoothed speed.
struct Speedo {
    last: u64,
    at: Instant,
    ema: f64,
}

impl Speedo {
    fn new(start: u64) -> Self {
        Self {
            last: start,
            at: Instant::now(),
            ema: 0.0,
        }
    }

    fn update(&mut self, now_bytes: u64) -> f64 {
        let now = Instant::now();
        let dt = now.duration_since(self.at).as_secs_f64();
        if dt > 0.0 {
            let inst = now_bytes.saturating_sub(self.last) as f64 / dt;
            self.ema = if self.ema == 0.0 {
                inst
            } else {
                0.3 * inst + 0.7 * self.ema
            };
            self.last = now_bytes;
            self.at = now;
        }
        self.ema
    }
}

/// Evaluations to wait after settling before trying one more connection.
const REPROBE_STEPS: u32 = 5;

/// Steers the connection count by measured throughput.
///
/// - Grows by half again (at least +1) per evaluation while each step gains
///   more than 10%, so a fast link reaches its best count in a few steps.
/// - A step that gained less is undone, and the controller settles.
/// - While settled it tries +1 every [`REPROBE_STEPS`] evaluations, since
///   network conditions change.
/// - Any 429 removes a connection and pauses growth for a while.
/// - Never grows past the per-host limit: extra workers would only queue for
///   a connection permit.
struct Adaptive {
    last_bytes: u64,
    at: Instant,
    /// Throughput and target from before the last growth step, until judged.
    pending: Option<(f64, usize)>,
    /// Evaluations since settling, or `None` while still ramping up.
    settled_for: Option<u32>,
    /// Evaluations left before growth is allowed again after a 429.
    cooldown: u32,
}

impl Adaptive {
    fn new() -> Self {
        Self {
            last_bytes: 0,
            at: Instant::now(),
            pending: None,
            settled_for: None,
            cooldown: 0,
        }
    }

    fn step(&mut self, ctx: &Ctx, cfg: &Config) {
        let now = Instant::now();
        let bytes = ctx.received.load(Ordering::Relaxed);
        let dt = now.duration_since(self.at).as_secs_f64().max(1e-3);
        let tp = bytes.saturating_sub(self.last_bytes) as f64 / dt;
        self.last_bytes = bytes;
        self.at = now;
        let target = ctx.target.load(Ordering::Relaxed);
        let set = |n: usize| {
            if n != target {
                ctx.target.store(n, Ordering::Relaxed);
                ctx.emit(Event::ConnectionsChanged { target: n });
                tracing::debug!(target = n, throughput = tp, "connections changed");
            }
        };

        if ctx.saw_429.swap(false, Ordering::Relaxed) {
            set(target.saturating_sub(1).max(1));
            self.pending = None;
            self.settled_for = Some(0);
            self.cooldown = REPROBE_STEPS * 2;
            return;
        }
        self.cooldown = self.cooldown.saturating_sub(1);

        let ceiling = cfg.max_connections.min(cfg.per_host_connections).max(1);
        let can_grow = target < ceiling
            && ctx
                .table
                .lock()
                .expect("table lock")
                .has_work(ctx.opts.steal && !ctx.opts.sequential, ctx.opts.min_split);

        if let Some((before, prev)) = self.pending.take() {
            if tp > before * 1.10 {
                if can_grow {
                    self.pending = Some((tp, target));
                    set((target + (target / 2).max(1)).min(ceiling));
                } else {
                    self.settled_for = Some(0);
                }
            } else {
                // The last step did not pay off: undo it.
                set(prev);
                self.settled_for = Some(0);
            }
            return;
        }
        match self.settled_for {
            None if can_grow => {
                self.pending = Some((tp, target));
                set((target + (target / 2).max(1)).min(ceiling));
            }
            None => self.settled_for = Some(0),
            Some(n) if n + 1 >= REPROBE_STEPS && self.cooldown == 0 && can_grow => {
                self.settled_for = Some(0);
                self.pending = Some((tp, target));
                set(target + 1);
            }
            Some(n) => self.settled_for = Some(n + 1),
        }
    }
}

/// Marks segments running far below the median speed for a while, so their
/// worker reconnects.
///
/// The median needs at least three connections. When fewer remain (the
/// others finished, leaving a slow tail), the last known median is used, as
/// that tail is exactly the case worth fixing.
fn slow_check(ctx: &Ctx, cfg: &Config, dt: f64, last_median: &mut Option<f64>) {
    let now = Instant::now();
    let mut t = ctx.table.lock().expect("table lock");
    let mut speeds = Vec::new();
    for (i, s) in t.segs.iter_mut().enumerate() {
        if s.assigned && !s.complete() {
            speeds.push((i, (s.claimed - s.sample_pos) as f64 / dt));
            s.sample_pos = s.claimed;
        } else {
            s.slow_since = None;
        }
    }
    let median = if speeds.len() >= 3 {
        let mut sorted: Vec<f64> = speeds.iter().map(|(_, v)| *v).collect();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let m = sorted[sorted.len() / 2];
        *last_median = Some(m);
        m
    } else if let Some(m) = *last_median {
        m
    } else {
        for (i, _) in &speeds {
            t.segs[*i].slow_since = None;
        }
        return;
    };
    for (i, v) in speeds {
        let s = &mut t.segs[i];
        if v < median * cfg.slow_factor {
            let since = *s.slow_since.get_or_insert(now);
            if now.duration_since(since) >= cfg.slow_window {
                tracing::debug!(segment = i, speed = v, median, "replacing slow connection");
                s.restart = true;
                s.slow_since = None;
            }
        } else {
            s.slow_since = None;
        }
    }
}

fn spawn_workers(ctx: &Arc<Ctx>, set: &mut JoinSet<()>) {
    if ctx.stop.is_cancelled() {
        return;
    }
    let target = ctx.target.load(Ordering::Relaxed);
    let active = ctx.active.load(Ordering::Acquire);
    if active >= target {
        return;
    }
    if !ctx
        .table
        .lock()
        .expect("table lock")
        .has_work(ctx.opts.steal && !ctx.opts.sequential, ctx.opts.min_split)
    {
        return;
    }
    for _ in active..target {
        ctx.active.fetch_add(1, Ordering::AcqRel);
        set.spawn(worker::run(ctx.clone()));
    }
}

/// Runs workers until all have exited, emitting progress and saving state.
async fn monitor(ctx: &Arc<Ctx>, cfg: &Config, state: &mut State, sp: &Path, total: Option<u64>) {
    let mut workers = JoinSet::new();
    spawn_workers(ctx, &mut workers);
    let mut tick = tokio::time::interval(cfg.progress_interval.max(Duration::from_millis(10)));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let start_written = ctx.table.lock().expect("table lock").written();
    let mut speedo = Speedo::new(0);
    let mut last_save = Instant::now();
    let mut saved_bytes = start_written;
    let mut adaptive = Adaptive::new();
    let mut last_adapt = Instant::now();
    let mut last_slow = Instant::now();
    let mut last_median = None;

    let progress = |ctx: &Ctx, speed: f64| {
        let t = ctx.table.lock().expect("table lock");
        Progress {
            downloaded: t.downloaded(),
            total,
            bytes_per_sec: speed,
            connections: ctx.transferring.load(Ordering::Relaxed),
        }
    };

    loop {
        tokio::select! {
            r = workers.join_next() => match r {
                None => break,
                Some(Err(e)) => ctx.fail(Error::Internal(format!("worker panicked: {e}"))),
                Some(Ok(())) => {}
            },
            _ = tick.tick() => {
                let now = Instant::now();
                let speed = speedo.update(ctx.received.load(Ordering::Relaxed));
                report_done(ctx);
                let written = ctx.table.lock().expect("table lock").written();
                ctx.emit(Event::Progress(progress(ctx, speed)));

                if now.duration_since(last_save) >= cfg.save_interval
                    || written.saturating_sub(saved_bytes) >= cfg.save_every_bytes
                {
                    if let Err(e) = save(ctx, state, sp).await {
                        ctx.fail(e);
                    }
                    last_save = Instant::now();
                    saved_bytes = written;
                }
                if cfg.adaptive && now.duration_since(last_adapt) >= cfg.adapt_interval {
                    adaptive.step(ctx, cfg);
                    last_adapt = now;
                }
                let since_slow = now.duration_since(last_slow);
                if since_slow >= Duration::from_secs(1) {
                    slow_check(ctx, cfg, since_slow.as_secs_f64(), &mut last_median);
                    last_slow = now;
                }
                spawn_workers(ctx, &mut workers);
            }
        }
    }
    report_done(ctx);
    ctx.emit(Event::Progress(progress(
        ctx,
        speedo.update(ctx.received.load(Ordering::Relaxed)),
    )));
}

/// Emits `SegmentDone` once for each newly completed segment.
fn report_done(ctx: &Ctx) {
    let done: Vec<(u64, u64)> = {
        let mut t = ctx.table.lock().expect("table lock");
        t.segs
            .iter_mut()
            .filter(|s| s.complete() && !s.done_reported)
            .map(|s| {
                s.done_reported = true;
                (s.start, s.end)
            })
            .collect()
    };
    for (start, end) in done {
        ctx.emit(Event::SegmentDone { start, end });
    }
}

/// Downloads with one connection, no ranges. Retries start over from zero,
/// and a pause cannot be resumed.
async fn run_single(env: &Env<'_>, probe: &ProbeResult, name: &str, final_path: &Path) -> Result<PathBuf> {
    let cfg = env.cfg();
    let sp = state_path(&part_path(final_path));
    if let (Some(size), true) = (probe.size, cfg.check_disk_space) {
        check_disk(&env.dir, size)?;
    }
    let sink = Arc::new(LocalFile::open(final_path, true)?);
    let table = Table {
        segs: Vec::new(),
        total: 0,
    };
    let ctx = make_ctx(env, probe, sink.clone(), table, 1);
    env.emit(Event::Started {
        file_name: name.to_owned(),
        total: probe.size,
        segments: 1,
        resumed_from: 0,
        ranges: false,
    });

    let ticker = {
        let ctx = ctx.clone();
        let total = probe.size;
        let every = cfg.progress_interval.max(Duration::from_millis(10));
        tokio::spawn(async move {
            let mut speedo = Speedo::new(0);
            let mut tick = tokio::time::interval(every);
            loop {
                tick.tick().await;
                let bytes = ctx.received.load(Ordering::Relaxed);
                ctx.emit(Event::Progress(Progress {
                    downloaded: bytes,
                    total,
                    bytes_per_sec: speedo.update(bytes),
                    connections: ctx.transferring.load(Ordering::Relaxed),
                }));
            }
        })
    };

    let backoff = &cfg.backoff;
    let resumable = probe.ranges_unknown_size;
    let mut pos = 0u64;
    let mut retries = Retries::default();
    let result = loop {
        let (url, url_gen) = ctx.current_url();
        let before = pos;
        let r = stream_single(&ctx, &url, probe.size, cfg.max_file_size, &mut pos, resumable).await;
        let e = match r {
            Ok(()) => break Ok(pos),
            Err(e) => e,
        };
        if resumable && pos > before {
            retries.reset(); // progress was kept; count only failures in a row
        }
        if matches!(e, Error::Cancelled) {
            break Err(e);
        }
        match classify(&e) {
            ErrorClass::Retry => {
                let Some((attempt, delay)) = retries.next(backoff, &e) else {
                    break Err(e);
                };
                env.emit(Event::Retrying {
                    attempt,
                    delay,
                    reason: e.to_string(),
                });
                tokio::select! {
                    _ = ctx.stop.cancelled() => break Err(Error::Cancelled),
                    _ = tokio::time::sleep(delay) => {}
                }
            }
            ErrorClass::Refresh if ctx.refresh_url(url_gen).await => {}
            _ => break Err(e),
        }
    };
    ticker.abort();

    match result {
        Ok(n) => {
            ctx.emit(Event::Progress(Progress {
                downloaded: n,
                total: probe.size,
                bytes_per_sec: 0.0,
                connections: 0,
            }));
            if let Some(expected) = probe.size
                && n != expected
            {
                let _ = sink.discard();
                return Err(Error::SizeMismatch { expected, actual: n });
            }
            finish(env, sink, n, &sp).await
        }
        Err(e) => {
            let _ = sink.discard();
            if env.control.token().is_cancelled() {
                return Err(env.stopped(0));
            }
            Err(e)
        }
    }
}

/// One GET of the whole file, or of the rest of it from `*pos` when the
/// server honors ranges (`resumable`). `*pos` always counts bytes written
/// to the sink, so after a failure it is where the next attempt continues.
///
/// Continuing sends `If-Range`: if the file changed, the server answers 200
/// with the whole new file, and we start over from zero with that response,
/// so two versions are never mixed.
async fn stream_single(
    ctx: &Ctx,
    url: &Url,
    expected: Option<u64>,
    max: Option<u64>,
    pos: &mut u64,
    resumable: bool,
) -> Result<()> {
    use reqwest::header::{CONTENT_RANGE, IF_RANGE, RANGE};
    if !resumable {
        *pos = 0;
    }
    let mut headers = reqwest::header::HeaderMap::new();
    if *pos > 0 {
        headers.insert(RANGE, format!("bytes={}-", *pos).parse().expect("ascii"));
        if let Some(v) = ctx.if_range.as_deref().and_then(|v| v.parse().ok()) {
            headers.insert(IF_RANGE, v);
        }
    }
    let (_, resp) = tokio::select! {
        _ = ctx.stop.cancelled() => return Err(Error::Cancelled),
        r = ctx.client.get(url, &headers) => r?,
    };
    match resp.status() {
        reqwest::StatusCode::PARTIAL_CONTENT if *pos > 0 => {
            let start = resp
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(crate::probe::parse_content_range)
                .map(|cr| cr.start);
            if start != Some(*pos) {
                return Err(Error::RangeMismatch(format!(
                    "asked for {}-, got start {start:?}",
                    *pos
                )));
            }
        }
        reqwest::StatusCode::OK => {
            if *pos > 0 {
                tracing::info!(from = *pos, "server sent the whole file; starting over");
            }
            *pos = 0;
        }
        _ => return Err(status_error(&resp)),
    }
    if *pos == 0 {
        let s = ctx.sink.clone();
        blocking(move || Ok(s.set_len(0)?)).await?;
    }
    ctx.received.store(*pos, Ordering::Relaxed);
    if let (Some(len), Some(limit)) = (resp.content_length(), max)
        && *pos + len > limit
    {
        return Err(Error::FileTooLarge {
            size: *pos + len,
            limit,
        });
    }
    ctx.transferring.fetch_add(1, Ordering::Relaxed);
    struct Dec<'a>(&'a AtomicUsize);
    impl Drop for Dec<'_> {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::Relaxed);
        }
    }
    let _guard = Dec(&ctx.transferring);

    let mut stream = resp.bytes_stream();
    let mut buf: Vec<u8> = Vec::with_capacity(ctx.opts.write_buffer);
    let stall = ctx.opts.stall_timeout;
    loop {
        let next = tokio::select! {
            biased;
            _ = ctx.stop.cancelled() => return Err(Error::Cancelled),
            r = tokio::time::timeout(stall, stream.next()) => r,
        };
        match next {
            Err(_) => {
                flush_single(ctx, &mut buf, pos).await?;
                return Err(Error::Stalled(stall));
            }
            Ok(Some(Err(e))) => {
                flush_single(ctx, &mut buf, pos).await?;
                return Err(Error::from_reqwest(e));
            }
            Ok(Some(Ok(chunk))) => {
                worker::throttle(&ctx.limiters, chunk.len()).await;
                ctx.received.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                buf.extend_from_slice(&chunk);
                let total = *pos + buf.len() as u64;
                if let Some(limit) = max
                    && total > limit
                {
                    return Err(Error::FileTooLarge { size: total, limit });
                }
                if buf.len() >= ctx.opts.write_buffer {
                    flush_single(ctx, &mut buf, pos).await?;
                }
            }
            Ok(None) => {
                flush_single(ctx, &mut buf, pos).await?;
                if let Some(e) = expected
                    && *pos < e
                {
                    return Err(Error::BodyEndedEarly { expected: e - *pos });
                }
                return Ok(());
            }
        }
    }
}

/// Writes `buf` at `*pos` and advances it, reusing the buffer.
async fn flush_single(ctx: &Ctx, buf: &mut Vec<u8>, pos: &mut u64) -> Result<()> {
    if buf.is_empty() {
        return Ok(());
    }
    let data = std::mem::take(buf);
    let sink = ctx.sink.clone();
    let off = *pos;
    let mut data = blocking(move || {
        sink.write_at(off, &data)?;
        Ok(data)
    })
    .await?;
    *pos += data.len() as u64;
    data.clear();
    *buf = data;
    Ok(())
}
