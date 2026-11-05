//! The host session: reads requests from the extension, runs downloads on
//! `idm-core`, and reports back.
//!
//! One session lives as long as the extension keeps its port open. When the
//! browser closes the pipe, every running download is paused (its state file
//! is saved) so the next session can resume it.

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use idm_core::header::{COOKIE, HeaderValue, REFERER, USER_AGENT};
use idm_core::{Config, Downloader, Error, Event, JobControl, NetConfig, NetworkPolicy, Request};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::config::HostConfig;
use crate::frame::{read_frame, write_frame};
use crate::proto::{Incoming, Outgoing, valid_id};

/// How long running downloads get to save their state when the browser
/// disconnects.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(15);

type Out = mpsc::UnboundedSender<Outgoing>;

/// What the host remembers about one download ID.
struct Entry {
    req: Request,
    /// Final name, once the engine has chosen it.
    file_name: Option<String>,
    downloaded: u64,
    run: Option<Running>,
}

#[derive(Clone)]
struct Running {
    control: JobControl,
    /// Wakes a job still waiting in the queue.
    wake: CancellationToken,
    /// Set by `cancel` (as opposed to `pause`).
    cancelled: Arc<AtomicBool>,
}

impl Running {
    fn new() -> Self {
        Self {
            control: JobControl::new(),
            wake: CancellationToken::new(),
            cancelled: Arc::default(),
        }
    }
    fn pause(&self) {
        self.control.pause();
        self.wake.cancel();
    }
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.control.cancel();
        self.wake.cancel();
    }
    fn is_cancel(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

type Jobs = Arc<Mutex<HashMap<String, Entry>>>;

struct Session {
    cfg: HostConfig,
    dl: Downloader,
    out: Out,
    jobs: Jobs,
    slots: Arc<Semaphore>,
    tasks: JoinSet<()>,
}

/// Builds the engine settings from the host config.
pub fn engine_config(cfg: &HostConfig) -> Config {
    Config {
        network: NetConfig {
            policy: if cfg.allow_private {
                NetworkPolicy::AllowPrivate
            } else {
                NetworkPolicy::PublicOnly
            },
            ..NetConfig::default()
        },
        connections: cfg.connections.max(1),
        max_connections: cfg.max_connections.max(cfg.connections).max(1),
        global_rate_limit: cfg.rate_limit.and_then(NonZeroU32::new),
        progress_interval: Duration::from_millis(500),
        ..Config::default()
    }
}

/// Runs one session until the browser closes `reader`.
pub async fn serve<R, W>(reader: R, writer: W, cfg: HostConfig) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    serve_with(reader, writer, cfg, Downloader::new).await
}

/// Like [`serve`], with a custom way to build the [`Downloader`].
pub async fn serve_with<R, W>(
    mut reader: R,
    mut writer: W,
    cfg: HostConfig,
    make: impl FnOnce(Config) -> idm_core::Result<Downloader>,
) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let dl = make(engine_config(&cfg))?;
    let (out, mut rx) = mpsc::unbounded_channel::<Outgoing>();
    let writer_task = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let bytes = serde_json::to_vec(&msg).expect("messages always serialize");
            if let Err(e) = write_frame(&mut writer, &bytes).await {
                // The browser is gone; nobody is left to tell.
                tracing::debug!(error = %e, "write to browser failed");
                break;
            }
        }
    });

    let mut s = Session {
        slots: Arc::new(Semaphore::new(cfg.max_jobs.max(1))),
        cfg,
        dl,
        out,
        jobs: Arc::default(),
        tasks: JoinSet::new(),
    };
    loop {
        let frame = match read_frame(&mut reader).await {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(e) => {
                tracing::warn!(error = %e, "bad frame from browser; ending session");
                break;
            }
        };
        match serde_json::from_slice::<Incoming>(&frame) {
            Ok(msg) => s.handle(msg),
            Err(e) => s.send(Outgoing::Error {
                id: None,
                message: format!("unreadable message: {e}"),
            }),
        }
        while s.tasks.try_join_next().is_some() {}
    }

    tracing::info!("browser disconnected; pausing downloads");
    for e in s.jobs.lock().expect("jobs lock").values() {
        if let Some(r) = &e.run {
            r.pause();
        }
    }
    let drain = async { while s.tasks.join_next().await.is_some() {} };
    if tokio::time::timeout(SHUTDOWN_GRACE, drain).await.is_err() {
        tracing::warn!("some downloads did not stop in time");
        s.tasks.shutdown().await;
    }
    // Last sender gone: the writer drains what is left and stops.
    drop(s);
    let _ = writer_task.await;
    Ok(())
}

impl Session {
    fn send(&self, msg: Outgoing) {
        let _ = self.out.send(msg);
    }

    fn error(&self, id: Option<&str>, message: impl Into<String>) {
        self.send(Outgoing::Error {
            id: id.map(str::to_owned),
            message: message.into(),
        });
    }

    fn handle(&mut self, msg: Incoming) {
        match msg {
            Incoming::Ping => self.send(Outgoing::Pong {
                version: env!("CARGO_PKG_VERSION").to_owned(),
                download_dir: self.cfg.download_dir.display().to_string(),
            }),
            Incoming::Download {
                id,
                url,
                file_name,
                referrer,
                cookies,
                user_agent,
            } => {
                if !valid_id(&id) {
                    return self.error(None, "invalid download id");
                }
                let req = match self.build_request(url, file_name, referrer, cookies, user_agent) {
                    Ok(r) => r,
                    Err(e) => return self.send(Outgoing::Failed { id, error: e }),
                };
                let mut jobs = self.jobs.lock().expect("jobs lock");
                if jobs.get(&id).is_some_and(|e| e.run.is_some()) {
                    drop(jobs);
                    return self.error(Some(&id), "already running");
                }
                // A known but stopped ID takes the new request (fresh cookies)
                // and keeps what we learned about its file.
                let entry = jobs.entry(id.clone()).or_insert_with(|| Entry {
                    req: req.clone(),
                    file_name: None,
                    downloaded: 0,
                    run: None,
                });
                entry.req = req;
                drop(jobs);
                self.start(id);
            }
            Incoming::Pause { id } => match self.running(&id) {
                Some(r) => r.pause(),
                None => self.error(Some(&id), "not running"),
            },
            Incoming::Resume { id } => {
                let known = self
                    .jobs
                    .lock()
                    .expect("jobs lock")
                    .get(&id)
                    .map(|e| e.run.is_some());
                match known {
                    Some(false) => self.start(id),
                    Some(true) => self.error(Some(&id), "already running"),
                    None => self.error(Some(&id), "unknown download; send it again"),
                }
            }
            Incoming::Cancel { id, file_name } => self.cancel(id, file_name),
        }
    }

    fn running(&self, id: &str) -> Option<Running> {
        self.jobs.lock().expect("jobs lock").get(id)?.run.clone()
    }

    fn build_request(
        &self,
        url: String,
        file_name: Option<String>,
        referrer: Option<String>,
        cookies: Option<String>,
        user_agent: Option<String>,
    ) -> Result<Request, String> {
        let mut req = Request::new(url, &self.cfg.download_dir);
        if let Some(n) = file_name.filter(|n| !n.trim().is_empty()) {
            req = req.file_name(n);
        }
        let value = |what: &str, v: String| {
            HeaderValue::from_str(&v).map_err(|_| format!("{what} contains characters HTTP does not allow"))
        };
        if let Some(c) = cookies.filter(|c| !c.is_empty()) {
            req = req.header(COOKIE, value("cookies", c)?);
        }
        // Only pass on a web page address as the referrer, not `file:` or
        // `chrome:` URLs that would reveal local paths.
        if let Some(r) = referrer.filter(|r| r.starts_with("https://") || r.starts_with("http://")) {
            req = req.header(REFERER, value("referrer", r)?);
        }
        if let Some(ua) = user_agent.filter(|u| !u.is_empty()) {
            req = req.header(USER_AGENT, value("user agent", ua)?);
        }
        Ok(req)
    }

    fn start(&mut self, id: String) {
        let run = Running::new();
        let req = {
            let mut jobs = self.jobs.lock().expect("jobs lock");
            let e = jobs.get_mut(&id).expect("caller inserted the entry");
            e.run = Some(run.clone());
            e.req.clone()
        };
        let job = Job {
            id,
            req,
            run,
            dl: self.dl.clone(),
            out: self.out.clone(),
            jobs: self.jobs.clone(),
            slots: self.slots.clone(),
            dir: self.cfg.download_dir.clone(),
        };
        self.tasks.spawn(job.run());
    }

    fn cancel(&self, id: String, hint: Option<String>) {
        let mut jobs = self.jobs.lock().expect("jobs lock");
        match jobs.get(&id) {
            Some(Entry { run: Some(r), .. }) => r.cancel(),
            Some(_) => {
                let e = jobs.remove(&id).expect("present");
                drop(jobs);
                if let Some(name) = e.file_name {
                    discard(&self.cfg.download_dir, &name);
                }
                self.send(Outgoing::Cancelled { id });
            }
            None => {
                drop(jobs);
                match hint {
                    Some(name) => {
                        discard(&self.cfg.download_dir, &name);
                        self.send(Outgoing::Cancelled { id });
                    }
                    None => self.error(Some(&id), "unknown download"),
                }
            }
        }
    }
}

/// Deletes `name.part` and `name.part.idm` in `dir`. `name` must already be a
/// plain, sanitized file name; anything else is ignored.
fn discard(dir: &std::path::Path, name: &str) {
    if idm_core::sink::sanitize_filename(name) != name {
        tracing::warn!("refusing to discard an unsafe file name");
        return;
    }
    let Ok(dir) = idm_core::sink::canonical_dir(dir) else {
        return;
    };
    let Ok(path) = idm_core::sink::path_in_dir(&dir, name) else {
        return;
    };
    let part = idm_core::sink::part_path(&path);
    for p in [idm_core::state::state_path(&part), part] {
        if let Err(e) = std::fs::remove_file(&p)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(error = %e, "could not delete partial file");
        }
    }
}

/// One run of one download, from queue to a final message.
struct Job {
    id: String,
    req: Request,
    run: Running,
    dl: Downloader,
    out: Out,
    jobs: Jobs,
    slots: Arc<Semaphore>,
    dir: PathBuf,
}

impl Job {
    fn send(&self, msg: Outgoing) {
        let _ = self.out.send(msg);
    }

    async fn run(self) {
        let permit = match self.slots.clone().try_acquire_owned() {
            Ok(p) => Some(p),
            Err(_) => {
                self.send(Outgoing::Queued { id: self.id.clone() });
                tokio::select! {
                    p = self.slots.clone().acquire_owned() => p.ok(),
                    _ = self.run.wake.cancelled() => None,
                }
            }
        };
        let result = match permit {
            Some(_permit) => self.download().await,
            // Stopped while queued: the engine never ran.
            None if self.run.is_cancel() => Err(Error::Cancelled),
            None => Err(Error::Paused),
        };
        self.finish(result);
    }

    async fn download(&self) -> idm_core::Result<PathBuf> {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let fwd = async {
            while let Some(ev) = rx.recv().await {
                self.on_event(ev);
            }
        };
        let dl = self
            .dl
            .clone()
            .download(self.req.clone(), Some(tx), self.run.control.clone());
        let (res, ()) = tokio::join!(dl, fwd);
        res
    }

    fn on_event(&self, ev: Event) {
        let id = self.id.clone();
        match ev {
            Event::Started {
                file_name,
                total,
                resumed_from,
                ..
            } => {
                if let Some(e) = self.jobs.lock().expect("jobs lock").get_mut(&id) {
                    e.file_name = Some(file_name.clone());
                    e.downloaded = resumed_from;
                }
                self.send(Outgoing::Started {
                    id,
                    file_name,
                    total,
                    resumed_from,
                });
            }
            Event::Progress(p) => {
                if let Some(e) = self.jobs.lock().expect("jobs lock").get_mut(&id) {
                    e.downloaded = p.downloaded;
                }
                self.send(Outgoing::Progress {
                    id,
                    downloaded: p.downloaded,
                    total: p.total,
                    bytes_per_sec: p.bytes_per_sec,
                    connections: p.connections,
                });
            }
            Event::Finished { bytes, .. } => {
                if let Some(e) = self.jobs.lock().expect("jobs lock").get_mut(&id) {
                    e.downloaded = bytes;
                }
            }
            Event::Paused { downloaded } => {
                if let Some(e) = self.jobs.lock().expect("jobs lock").get_mut(&id) {
                    e.downloaded = downloaded;
                }
            }
            _ => {}
        }
    }

    /// Sends exactly one final message and updates the table.
    fn finish(self, result: idm_core::Result<PathBuf>) {
        let id = self.id.clone();
        let mut jobs = self.jobs.lock().expect("jobs lock");
        let (downloaded, file_name) = jobs
            .get(&id)
            .map(|e| (e.downloaded, e.file_name.clone()))
            .unwrap_or_default();
        let msg = match result {
            Ok(path) => {
                jobs.remove(&id);
                Outgoing::Finished {
                    id,
                    path: path.display().to_string(),
                    bytes: downloaded,
                }
            }
            Err(Error::Cancelled) => {
                jobs.remove(&id);
                drop(jobs);
                // Queued jobs never reached the engine, which would have
                // deleted these itself.
                if let Some(name) = file_name {
                    discard(&self.dir, &name);
                }
                return self.send(Outgoing::Cancelled { id });
            }
            Err(Error::Paused) => {
                if let Some(e) = jobs.get_mut(&id) {
                    e.run = None;
                }
                Outgoing::Paused { id, downloaded }
            }
            Err(e) => {
                // Kept so `resume` can retry it.
                if let Some(e) = jobs.get_mut(&id) {
                    e.run = None;
                }
                Outgoing::Failed {
                    id,
                    error: e.to_string(),
                }
            }
        };
        drop(jobs);
        self.send(msg);
    }
}
