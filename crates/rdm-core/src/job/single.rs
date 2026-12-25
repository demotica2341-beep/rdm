//! Downloads over one connection: servers without range support, or of
//! unknown size.

use super::*;

/// Downloads with one connection, no ranges. Retries start over from zero,
/// and a pause cannot be resumed.
pub(super) async fn run_single(
    env: &Env<'_>,
    probe: &ProbeResult,
    name: &str,
    final_path: &Path,
) -> Result<PathBuf> {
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
            if worker::file_changed(ctx, resp.headers()) == Some(true) {
                return Err(Error::SourceChanged);
            }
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
                tokio::select! {
                    biased;
                    _ = ctx.stop.cancelled() => return Err(Error::Cancelled),
                    _ = worker::throttle(&ctx.global, &ctx.rate, chunk.len()) => {}
                }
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
