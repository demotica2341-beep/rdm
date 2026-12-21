//! The host session: reads requests from the extension, runs downloads on
//! `rdm-core`, and reports back.
//!
//! A [`Hub`] holds the downloads; a [`Session`] is one browser connection to
//! it. Run by the browser, the program has one of each: when the browser
//! closes the pipe, every running download is paused (its state file is
//! saved) so the next session can resume it. The background service keeps
//! one hub while browsers come and go.

mod job;

use job::{Job, discard};

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use rdm_core::header::{COOKIE, HeaderValue, REFERER, USER_AGENT};
use rdm_core::{Config, Downloader, Error, Event, JobControl, NetConfig, NetworkPolicy, Request};
use rdm_library::update::{self, Outcome};
use rdm_library::{Busy, Control, Library, Options, Source, Status, Tracker, schedule};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Semaphore, mpsc, watch};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::config::{self, HostConfig, same_dir};
use crate::frame::{read_frame, write_frame};
use crate::proto::{FEATURES, FolderPurpose, Incoming, Outgoing, valid_id};
use crate::system::{self, FolderPicker, TuiLauncher};

/// What the host uses outside the browser pipe. [`HostEnv::system`] is the
/// real one; tests swap in temporary folders and fake windows.
#[derive(Clone)]
pub struct HostEnv {
    /// The download list shared with `rdm`, so the TUI shows browser
    /// downloads. `None` keeps no record.
    pub library: Option<Library>,
    /// Where folder changes are saved. `None` keeps them for this session.
    pub config_path: Option<PathBuf>,
    pub pick_folder: FolderPicker,
    pub open_tui: TuiLauncher,
    /// This program, for the daily look for a newer rdm (which installs it
    /// when automatic updates are on). `None` never looks.
    pub update_exe: Option<PathBuf>,
    /// This is the background service: downloads outlive the browser.
    pub service: bool,
}

impl HostEnv {
    /// The user's download list and settings file, the system folder
    /// window (in front of `parent_window`), and a real terminal.
    pub fn system(parent_window: Option<isize>) -> Self {
        let library = match Library::open() {
            Ok(l) => Some(l),
            Err(e) => {
                tracing::warn!(error = %e, "download list unavailable; browser downloads won't show in rdm");
                None
            }
        };
        Self {
            library,
            config_path: config::path(),
            pick_folder: system::folder_picker(parent_window),
            open_tui: system::tui_launcher(),
            update_exe: std::env::current_exe().ok(),
            service: false,
        }
    }
}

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
    /// Its number in the shared download list, which is how the rdm
    /// manager refers to it in control requests.
    lib_id: Option<u64>,
}

/// How often requests from the rdm manager are looked for.
const CONTROL_POLL: Duration = Duration::from_millis(500);

/// A speed limit from the extension: 0 or `null` is full speed.
fn limit(bytes_per_sec: Option<u64>) -> Option<NonZeroU32> {
    bytes_per_sec.and_then(|b| NonZeroU32::new(b.min(u64::from(u32::MAX)) as u32))
}

fn limit_out(l: Option<NonZeroU32>) -> Option<u64> {
    l.map(|l| u64::from(l.get()))
}

#[derive(Clone)]
struct Running {
    /// The engine's handle on the current attempt; a new one after the
    /// schedule stopped the last.
    control: Arc<Mutex<JobControl>>,
    /// Wakes a job still waiting in the queue.
    wake: CancellationToken,
    /// Set by `cancel` (as opposed to `pause`).
    cancelled: Arc<AtomicBool>,
}

impl Running {
    fn new() -> Self {
        Self {
            control: Arc::default(),
            wake: CancellationToken::new(),
            cancelled: Arc::default(),
        }
    }
    fn control(&self) -> std::sync::MutexGuard<'_, JobControl> {
        self.control.lock().expect("control lock")
    }
    // `wake` goes first: `renew` looks at it under the lock.
    fn pause(&self) {
        self.wake.cancel();
        self.control().pause();
    }
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.wake.cancel();
        self.control().cancel();
    }
    /// After a pause: if it wasn't the user's, gets ready to go on.
    fn renew(&self) -> bool {
        let mut c = self.control();
        if self.wake.is_cancelled() {
            return false;
        }
        *c = JobControl::new();
        true
    }
    fn is_cancel(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

type Jobs = Arc<Mutex<HashMap<String, Entry>>>;
type Cfg = Arc<Mutex<HostConfig>>;

/// The downloads, and everything that outlives one browser connection.
pub struct HubInner {
    cfg: Cfg,
    env: HostEnv,
    dl: Downloader,
    jobs: Jobs,
    slots: Arc<Semaphore>,
    tasks: TaskTracker,
    /// A folder window is open; only one at a time.
    picking: Arc<AtomicBool>,
    /// True while the schedule says not to download.
    hold: watch::Sender<bool>,
    /// The limit last given to the engine for all downloads together.
    shared_limit: Mutex<Option<u32>>,
    clients: Mutex<Vec<Out>>,
    /// The latest news of each download, oldest first, for a browser that
    /// connects (again) to the background service.
    news: Mutex<Vec<(String, Outgoing)>>,
}

/// A shared handle to the downloads.
#[derive(Clone)]
pub struct Hub(Arc<HubInner>);

impl std::ops::Deref for Hub {
    type Target = HubInner;
    fn deref(&self) -> &HubInner {
        &self.0
    }
}

/// Downloads whose news is kept.
const MAX_NEWS: usize = 500;

/// One browser connection. Without `out`, a request from the rdm manager.
struct Session {
    hub: Hub,
    out: Option<Out>,
    pick_folder: FolderPicker,
}

impl std::ops::Deref for Session {
    type Target = Hub;
    fn deref(&self) -> &Hub {
        &self.hub
    }
}

fn folders_msg(cfg: &HostConfig, purpose: Option<FolderPurpose>, chosen: Option<&Path>) -> Outgoing {
    Outgoing::Folders {
        purpose,
        chosen: chosen.map(|p| p.display().to_string()),
        download_dir: cfg.download_dir.display().to_string(),
        folders: cfg
            .allowed_folders()
            .iter()
            .map(|p| p.display().to_string())
            .collect(),
    }
}

fn save_cfg(env: &HostEnv, cfg: &HostConfig) {
    if let Some(p) = &env.config_path
        && let Err(e) = cfg.save_to(p)
    {
        tracing::warn!(error = %e, "could not save the folder setting");
    }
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

/// Runs one session until the browser closes `reader`, with the real
/// download list, settings file and desktop.
pub async fn serve<R, W>(reader: R, writer: W, cfg: HostConfig) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    serve_with(reader, writer, cfg, HostEnv::system(None), Downloader::new).await
}

/// Like [`serve`], with a chosen environment and a custom way to build the
/// [`Downloader`].
pub async fn serve_with<R, W>(
    reader: R,
    writer: W,
    cfg: HostConfig,
    env: HostEnv,
    make: impl FnOnce(Config) -> rdm_core::Result<Downloader>,
) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let hub = Hub::new(cfg, env, make)?;
    hub.update_daily();
    let mut poll = tokio::time::interval(CONTROL_POLL);
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let session = hub.session(reader, writer, None);
    tokio::pin!(session);
    loop {
        tokio::select! {
            r = &mut session => break r,
            _ = poll.tick() => hub.tick(),
        }
    }
}

impl Hub {
    pub fn new(
        cfg: HostConfig,
        env: HostEnv,
        make: impl FnOnce(Config) -> rdm_core::Result<Downloader>,
    ) -> Result<Self> {
        Ok(Self(Arc::new(HubInner {
            dl: make(engine_config(&cfg))?,
            slots: Arc::new(Semaphore::new(cfg.max_jobs.max(1))),
            shared_limit: Mutex::new(cfg.rate_limit.filter(|&l| l > 0)),
            cfg: Arc::new(Mutex::new(cfg)),
            env,
            jobs: Arc::default(),
            tasks: TaskTracker::new(),
            picking: Arc::default(),
            hold: watch::Sender::new(false),
            clients: Mutex::default(),
            news: Mutex::default(),
        })))
    }

    /// The engine, for downloads that don't come from the browser. They
    /// share its limits.
    pub fn downloader(&self) -> &Downloader {
        &self.dl
    }

    /// Whether the schedule says not to download now.
    pub fn held(&self) -> bool {
        *self.hold.borrow()
    }

    /// Whether any browser download is running or waiting.
    pub fn busy(&self) -> bool {
        !self.tasks.is_empty()
    }

    /// Serves one browser until it closes `reader`. When the last one of a
    /// hub run by the browser goes, call [`Hub::shutdown`].
    /// `pick_folder` replaces the environment's folder window.
    pub async fn session<R, W>(
        &self,
        mut reader: R,
        mut writer: W,
        pick_folder: Option<FolderPicker>,
    ) -> Result<()>
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin + Send + 'static,
    {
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
        self.clients.lock().expect("clients lock").push(out.clone());
        let s = Session {
            hub: self.clone(),
            pick_folder: pick_folder.unwrap_or_else(|| self.env.pick_folder.clone()),
            out: Some(out.clone()),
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
        }
        if !self.env.service {
            self.shutdown().await;
        }
        self.clients
            .lock()
            .expect("clients lock")
            .retain(|c| !c.same_channel(&out));
        // Last sender gone: the writer drains what is left and stops.
        drop((s, out));
        let _ = writer_task.await;
        Ok(())
    }

    /// Pauses every download and waits for their progress to be saved.
    pub async fn shutdown(&self) {
        tracing::info!("pausing browser downloads");
        for e in self.jobs.lock().expect("jobs lock").values() {
            if let Some(r) = &e.run {
                r.pause();
            }
        }
        self.tasks.close();
        if tokio::time::timeout(SHUTDOWN_GRACE, self.tasks.wait())
            .await
            .is_err()
        {
            tracing::warn!("some downloads did not stop in time");
        }
    }

    /// Tells every connected browser, and remembers news about a download.
    fn tell(&self, msg: Outgoing) {
        if let Some(id) = msg.news_of() {
            let mut news = self.news.lock().expect("news lock");
            news.retain(|(i, _)| i != id);
            news.push((id.to_owned(), msg.clone()));
            if news.len() > MAX_NEWS {
                news.remove(0);
            }
        }
        for c in self.clients.lock().expect("clients lock").iter() {
            let _ = c.send(msg.clone());
        }
    }

    /// Acts on requests from the rdm manager and on the schedule. Called
    /// about twice a second.
    pub fn tick(&self) {
        self.poll_controls();
        let rules = self
            .env
            .library
            .as_ref()
            .map(|l| l.prefs().schedule)
            .unwrap_or_default();
        let now = schedule::now(&rules);
        self.hold
            .send_if_modified(|h| std::mem::replace(h, now.hold) != now.hold);
        let own = self.cfg().rate_limit.filter(|&l| l > 0);
        let limit = own.into_iter().chain(now.limit).min();
        let mut current = self.shared_limit.lock().expect("limit lock");
        if *current != limit {
            *current = limit;
            self.dl.set_global_rate_limit(limit.and_then(NonZeroU32::new));
        }
    }

    fn cfg(&self) -> std::sync::MutexGuard<'_, HostConfig> {
        self.cfg.lock().expect("config lock")
    }

    /// Acts on requests the rdm manager left for downloads this host runs
    /// or remembers. They go through the same paths as the extension's own
    /// messages, so the extension hears about every change.
    fn poll_controls(&self) {
        let Some(lib) = self.env.library.clone() else {
            return;
        };
        let mine: HashMap<u64, String> = self
            .jobs
            .lock()
            .expect("jobs lock")
            .iter()
            .filter_map(|(key, e)| e.lib_id.map(|id| (id, key.clone())))
            .collect();
        if mine.is_empty() {
            return;
        }
        let s = Session {
            hub: self.clone(),
            out: None,
            pick_folder: self.env.pick_folder.clone(),
        };
        for c in lib.take_controls(|id| mine.contains_key(&id)) {
            let Some(id) = mine.get(&c.id()).cloned() else {
                continue;
            };
            s.handle(match c {
                Control::Pause { .. } => Incoming::Pause { id },
                Control::Resume { .. } => Incoming::Resume { id },
                Control::Cancel { .. } => Incoming::Cancel { id, file_name: None },
                Control::SetLimit { limit, .. } => Incoming::SetLimit {
                    id,
                    rate_limit: limit.map(u64::from),
                },
                // For the service's own queue; never one of these IDs.
                Control::Relink { .. } | Control::StopService => continue,
            });
        }
    }

    /// Looks for a newer rdm once a day, in the background, and installs it
    /// if automatic updates are on. This session keeps running the old
    /// program; the extension is told, so it can reload itself (and start
    /// the new rdm-host) when no download is running.
    pub fn update_daily(&self) {
        let (Some(exe), Some(lib)) = (self.env.update_exe.clone(), self.env.library.clone()) else {
            return;
        };
        let hub = self.clone();
        tokio::spawn(async move {
            match update::daily(&lib, &exe, &mut |line| tracing::info!("{line}")).await {
                Ok(Some(found)) => hub.report_update(found),
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %format!("{e:#}"), "couldn't update rdm"),
            }
        });
    }

    /// Tells the extension what a look for a newer rdm found.
    fn report_update(&self, found: Outcome) {
        match found {
            Outcome::Installed { version, installed } => {
                tracing::info!(%version, "installed a newer rdm");
                self.tell(Outgoing::Updated {
                    version,
                    extension: !installed.extensions.is_empty(),
                });
            }
            Outcome::Available {
                version,
                from_source: false,
            } => self.tell(Outgoing::UpdateAvailable { version }),
            other => tracing::debug!(?other, "update look"),
        }
    }
}

impl Session {
    /// Messages about a download go to every browser, answers to this one.
    fn send(&self, msg: Outgoing) {
        match &self.out {
            Some(out) if msg.news_of().is_none() => {
                let _ = out.send(msg);
            }
            _ => self.tell(msg),
        }
    }

    fn error(&self, id: Option<&str>, message: impl Into<String>) {
        self.send(Outgoing::Error {
            id: id.map(str::to_owned),
            message: message.into(),
        });
    }

    /// The Install button in the popup.
    fn install_update(&self) {
        let (Some(exe), Some(lib)) = (self.env.update_exe.clone(), self.env.library.clone()) else {
            return self.error(None, "this rdm can't update itself");
        };
        let (hub, out) = (self.hub.clone(), self.out.clone());
        tokio::spawn(async move {
            let fail = |message: String| {
                if let Some(o) = &out {
                    let _ = o.send(Outgoing::Error { id: None, message });
                }
            };
            match update::check(&exe, true, &mut |line| tracing::info!("{line}")).await {
                Ok(Outcome::UpToDate) => fail("rdm is already up to date".into()),
                Ok(Outcome::Available { .. }) => {
                    fail("this rdm was built from source; update the source and run install.cmd".into())
                }
                Ok(found) => {
                    let mut prefs = lib.prefs();
                    update::remember(&mut prefs, &found);
                    let _ = lib.save_prefs(&prefs);
                    hub.report_update(found);
                }
                Err(e) => fail(format!("couldn't update rdm: {e:#}")),
            }
        });
    }

    /// Where a download without a chosen folder goes, and the site's
    /// settings for it: where it was, if it is in the list unfinished;
    /// else the site's folder, or the download folder.
    fn place(&self, url: &str, chosen: Option<PathBuf>, rate_limit: Option<u64>) -> (PathBuf, Option<u64>) {
        let default = || self.cfg().download_dir.clone();
        let Some(lib) = &self.env.library else {
            return (chosen.unwrap_or_else(default), rate_limit);
        };
        let site = lib.sites().for_url(url);
        let before = lib.load().ok().and_then(|l| {
            l.downloads
                .into_iter()
                .find(|e| e.source == Source::Browser && e.status != Status::Done && e.url == url)
        });
        // A download resumed at full speed was set to it on purpose.
        let limit = rate_limit.or_else(|| match before {
            Some(_) => None,
            None => site.limit.map(u64::from),
        });
        let dir = chosen
            .or_else(|| before.map(|e| e.dir))
            .or(site.dir)
            .unwrap_or_else(default);
        (dir, limit)
    }

    fn handle(&self, msg: Incoming) {
        match msg {
            Incoming::Ping => {
                let cfg = self.cfg();
                let pong = Outgoing::Pong {
                    version: env!("CARGO_PKG_VERSION").to_owned(),
                    download_dir: cfg.download_dir.display().to_string(),
                    folders: cfg
                        .allowed_folders()
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect(),
                    features: FEATURES.iter().map(|f| f.to_string()).collect(),
                };
                drop(cfg);
                self.send(pong);
                // A browser that reconnects to the background service hears
                // what happened to its downloads meanwhile.
                if let Some(out) = &self.out {
                    for (_, msg) in self.news.lock().expect("news lock").iter() {
                        let _ = out.send(msg.clone());
                    }
                }
                if let Some(version) = self
                    .env
                    .library
                    .as_ref()
                    .filter(|_| self.env.update_exe.is_some())
                    .and_then(|l| update::available(&l.prefs()))
                {
                    self.send(Outgoing::UpdateAvailable { version });
                }
            }
            Incoming::InstallUpdate => self.install_update(),
            Incoming::ChooseFolder { purpose } => self.choose_folder(purpose),
            Incoming::SetDefaultDir { dir } => {
                let mut cfg = self.cfg();
                let Some(dir) = cfg.allowed(Path::new(&dir)) else {
                    drop(cfg);
                    return self.error(None, "choose that folder with Change… first");
                };
                // Keep the old default selectable.
                let old = std::mem::replace(&mut cfg.download_dir, dir.clone());
                cfg.remember(&old);
                cfg.folders.retain(|f| !same_dir(f, &dir));
                save_cfg(&self.env, &cfg);
                let msg = folders_msg(&cfg, None, None);
                drop(cfg);
                self.send(msg);
            }
            Incoming::OpenTui => {
                if self.env.library.as_ref().is_some_and(Library::tui_open) {
                    return self.send(Outgoing::TuiOpened { already_open: true });
                }
                match (self.env.open_tui)() {
                    Ok(()) => self.send(Outgoing::TuiOpened { already_open: false }),
                    Err(e) => self.error(None, format!("{e:#}")),
                }
            }
            Incoming::Download {
                id,
                url,
                file_name,
                referrer,
                cookies,
                user_agent,
                rate_limit,
                dir,
            } => {
                if !valid_id(&id) {
                    return self.error(None, "invalid download id");
                }
                // Only folders the user chose: the download folder, or one
                // picked in the folder window.
                let chosen = match dir {
                    None => Ok(None),
                    Some(d) => self.cfg().allowed(Path::new(&d)).map(Some).ok_or(()),
                };
                let Ok(chosen) = chosen else {
                    return self.send(Outgoing::Failed {
                        id,
                        error: "that folder isn't allowed; choose it in the rdm popup first".into(),
                    });
                };
                let (dir, rate_limit) = self.place(&url, chosen, rate_limit);
                if let Err(e) = std::fs::create_dir_all(&dir) {
                    return self.send(Outgoing::Failed {
                        id,
                        error: format!("can't use folder {}: {e}", dir.display()),
                    });
                }
                let mut req = match self.build_request(url, &dir, file_name, referrer, cookies, user_agent) {
                    Ok(r) => r,
                    Err(e) => return self.send(Outgoing::Failed { id, error: e }),
                };
                req.rate_limit = limit(rate_limit);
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
                    lib_id: None,
                });
                entry.req = req;
                drop(jobs);
                self.start(id);
            }
            Incoming::SetLimit { id, rate_limit } => {
                let mut jobs = self.jobs.lock().expect("jobs lock");
                let Some(e) = jobs.get_mut(&id) else {
                    drop(jobs);
                    return self.error(Some(&id), "unknown download; send it again");
                };
                e.req.rate_limit = limit(rate_limit);
                let new = limit_out(e.req.rate_limit);
                if let Some(r) = &e.run {
                    // Takes effect at once; every connection stays open.
                    r.control().set_rate_limit(e.req.rate_limit);
                }
                drop(jobs);
                self.send(Outgoing::Limit { id, rate_limit: new });
            }
            Incoming::Pause { id } => {
                let mut jobs = self.jobs.lock().expect("jobs lock");
                match jobs.get_mut(&id) {
                    Some(Entry { run: Some(r), .. }) => r.pause(),
                    _ => {
                        drop(jobs);
                        self.error(Some(&id), "not running");
                    }
                }
            }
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

    /// Opens the folder window on a blocking thread; the answer comes back
    /// as a `folders` message.
    fn choose_folder(&self, purpose: FolderPurpose) {
        if self.picking.swap(true, Ordering::AcqRel) {
            return self.error(None, "the folder window is already open");
        }
        let (cfg, env, hub, pick) = (
            self.cfg.clone(),
            self.env.clone(),
            self.hub.clone(),
            self.pick_folder.clone(),
        );
        let start = cfg.lock().expect("config lock").download_dir.clone();
        tokio::task::spawn_blocking(move || {
            let chosen = pick(Some(start));
            let mut c = cfg.lock().expect("config lock");
            if let Some(p) = &chosen {
                match purpose {
                    FolderPurpose::Default => {
                        let old = std::mem::replace(&mut c.download_dir, p.clone());
                        c.remember(&old);
                        c.folders.retain(|f| !same_dir(f, p));
                    }
                    FolderPurpose::Pick => c.remember(p),
                }
                save_cfg(&env, &c);
            }
            // Free the window before answering: the extension may ask
            // again as soon as it hears back.
            hub.picking.store(false, Ordering::Release);
            hub.tell(folders_msg(&c, Some(purpose), chosen.as_deref()));
        });
    }

    fn build_request(
        &self,
        url: String,
        dir: &Path,
        file_name: Option<String>,
        referrer: Option<String>,
        cookies: Option<String>,
        user_agent: Option<String>,
    ) -> Result<Request, String> {
        let mut req = Request::new(url, dir);
        if let Some(lib) = &self.env.library {
            lib.sites().for_url(&req.url).cap(&mut req);
        }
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

    fn start(&self, id: String) {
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
            hub: self.hub.clone(),
            tracker: None,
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
                    discard(&e.req.dest_dir, &name);
                    self.forget(&e.req.dest_dir, &name);
                }
                self.send(Outgoing::Cancelled { id });
            }
            None => {
                drop(jobs);
                match hint {
                    Some(name) => {
                        // The list knows if it went to another folder.
                        let dir = self
                            .env
                            .library
                            .as_ref()
                            .and_then(|l| l.load().ok())
                            .and_then(|l| {
                                l.downloads.into_iter().find(|e| {
                                    e.source == Source::Browser
                                        && e.status != Status::Done
                                        && e.file_name.as_deref() == Some(&*name)
                                })
                            })
                            .map(|e| e.dir)
                            .unwrap_or_else(|| self.cfg().download_dir.clone());
                        discard(&dir, &name);
                        self.forget(&dir, &name);
                        self.send(Outgoing::Cancelled { id });
                    }
                    None => self.error(Some(&id), "unknown download"),
                }
            }
        }
    }

    /// Drops a cancelled browser download from the shared list.
    fn forget(&self, dir: &Path, name: &str) {
        let Some(lib) = &self.env.library else { return };
        let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.to_owned());
        let _ = lib.update(|l| {
            l.downloads.retain(|e| {
                !(e.source == Source::Browser
                    && e.status != Status::Done
                    && same_dir(&e.dir, &dir)
                    && e.file_name.as_deref() == Some(name))
            })
        });
    }
}
