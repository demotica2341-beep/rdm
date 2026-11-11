//! Downloads split into segments fetched over several connections: the
//! workers, the monitor that saves state and reports progress, the adaptive
//! connection count, and the slow-connection check.

use super::*;

pub(super) async fn run_segmented(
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
