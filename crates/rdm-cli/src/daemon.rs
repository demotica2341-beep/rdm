//! `rdm daemon`: the background service. It runs the queue in the saved
//! list, and the browser's downloads through [`rdm_host::Hub`], so both go
//! on with every window and the browser closed.
//!
//! Other programs talk to it as described in [`rdm_library::service`].

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail};
use rdm_core::{Downloader, Error, Event, JobControl};
use rdm_host::relay::{self, Listener};
use rdm_host::{HostConfig, HostEnv, Hub};
use rdm_library::service::{self, Live, autostart};
use tokio::sync::mpsc;

use crate::library::{Busy, Control, Library, Options, Tracker};
use crate::tui::DEFAULT_MAX_ACTIVE;

/// How often the queue, requests and the schedule are looked at.
const TICK: Duration = Duration::from_millis(500);
/// How long downloads get to save their progress when the service ends.
const STOP_GRACE: Duration = Duration::from_secs(15);

#[derive(clap::Subcommand, Debug, Clone)]
pub(crate) enum DaemonCmd {
    /// Start it now, and whenever rdm or the browser needs it (default).
    Start,
    /// Pause its downloads, end it, and stop using it.
    Stop,
    /// Say whether it is running.
    Status,
    /// Start it when you log in, or not.
    Autostart {
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
    /// Run it in this window (what `start` starts).
    Run,
}

pub(crate) async fn command(cmd: Option<DaemonCmd>) -> Result<ExitCode> {
    let lib = Library::open()?;
    let me = std::env::current_exe().context("finding this program")?;
    match cmd.unwrap_or(DaemonCmd::Start) {
        DaemonCmd::Start => {
            turn_on(&lib, &me)?;
            println!("The rdm service is running. Downloads go on with every window closed.");
        }
        DaemonCmd::Stop => {
            let was = turn_off(&lib)?;
            println!(
                "{}",
                if was {
                    "Stopping the rdm service."
                } else {
                    "The rdm service isn't running."
                }
            );
        }
        DaemonCmd::Status => {
            let running = lib.service_running();
            println!("service:  {}", if running { "running" } else { "not running" });
            println!(
                "at login: {}",
                if autostart::is_on() {
                    "starts"
                } else {
                    "doesn't start"
                }
            );
            if running {
                let list = lib.load()?;
                println!(
                    "queue:    {} running, {} waiting",
                    lib.live().len(),
                    lib.waiting(&list).len()
                );
            }
        }
        DaemonCmd::Autostart { state } => {
            let on = state == "on";
            autostart::set(on.then_some(me.as_path()))?;
            println!(
                "The rdm service {} when you log in.",
                if on { "starts" } else { "doesn't start" }
            );
        }
        DaemonCmd::Run => run(lib, me).await?,
    }
    Ok(ExitCode::SUCCESS)
}

/// Starts the service and has rdm use it from now on.
pub(crate) fn turn_on(lib: &Library, rdm: &Path) -> Result<()> {
    lib.start_service(rdm)?;
    lib.update_prefs(|p| p.service = Some(true))?;
    Ok(())
}

/// Asks the service to end, and stops using it. Returns whether it ran.
pub(crate) fn turn_off(lib: &Library) -> Result<bool> {
    lib.update_prefs(|p| p.service = Some(false))?;
    let running = lib.service_running();
    if running {
        lib.send_control(&Control::StopService)?;
    }
    Ok(running)
}

enum Msg {
    Event(u64, Event),
    Done(u64, rdm_core::Result<PathBuf>),
}

struct Run {
    control: JobControl,
    tracker: Tracker,
    live: Live,
    /// Stopped by the schedule or the end of the service: goes on later.
    for_now: bool,
    /// Go on with this link once stopped.
    relink: Option<String>,
}

/// Runs the saved queue.
struct Runner {
    lib: Library,
    dl: Downloader,
    running: HashMap<u64, Run>,
    tx: mpsc::UnboundedSender<Msg>,
    stopping: bool,
    /// `live.json` says something is running.
    told: bool,
}

impl Runner {
    fn new(lib: Library, dl: Downloader) -> (Self, mpsc::UnboundedReceiver<Msg>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let runner = Self {
            lib,
            dl,
            running: HashMap::new(),
            tx,
            stopping: false,
            told: true, // clears what an earlier service left
        };
        (runner, rx)
    }

    /// Looks at requests, the schedule (`hold`) and the queue.
    fn tick(&mut self, hold: bool) {
        for c in self
            .lib
            .take_controls(|id| id == Control::SERVICE || self.running.contains_key(&id))
        {
            self.control(c);
        }
        if hold || self.stopping {
            self.stop_for_now();
        } else {
            self.start_waiting();
        }
        if self.told || !self.running.is_empty() {
            let live = self.running.iter().map(|(id, r)| (*id, r.live.clone())).collect();
            if let Err(e) = self.lib.save_live(&live) {
                tracing::warn!(error = %format!("{e:#}"), "couldn't save progress for the manager");
            }
            self.told = !self.running.is_empty();
        }
    }

    fn control(&mut self, c: Control) {
        if c == Control::StopService {
            self.stopping = true;
            return;
        }
        let Some(r) = self.running.get_mut(&c.id()) else {
            return;
        };
        match c {
            Control::Pause { .. } => {
                r.for_now = false;
                r.relink = None;
                r.control.pause();
            }
            Control::Cancel { .. } => r.control.cancel(),
            Control::SetLimit { id, limit } => {
                r.control.set_rate_limit(limit.and_then(NonZeroU32::new));
                let _ = self.lib.update(|l| {
                    if let Some(e) = l.get_mut(id) {
                        e.options.limit = limit;
                    }
                });
            }
            Control::Relink { url, .. } => {
                r.relink = Some(url);
                r.control.pause();
            }
            Control::Resume { .. } | Control::StopService => {}
        }
    }

    fn stop_for_now(&mut self) {
        for r in self.running.values_mut().filter(|r| !r.for_now) {
            r.for_now = true;
            r.control.pause();
        }
    }

    fn start_waiting(&mut self) {
        let list = match self.lib.load() {
            Ok(l) => l,
            Err(e) => return tracing::warn!(error = %format!("{e:#}"), "couldn't read the download list"),
        };
        let max = self.lib.prefs().max_active.unwrap_or(DEFAULT_MAX_ACTIVE);
        for id in self.lib.waiting(&list) {
            if max != 0 && self.running.len() >= max {
                return;
            }
            let entry = list.get(id).expect("waiting downloads are in the list");
            if let Err(e) = self.start(entry) {
                // Another window got it first, or it can't run at all.
                // Either way it must not be tried twice a second forever.
                let _ = if e.is::<Busy>() {
                    self.lib.update(|l| l.dequeue(id)).map(|_| ())
                } else {
                    tracing::warn!(id, error = %format!("{e:#}"), "couldn't start a download");
                    self.lib.fail(id, &format!("{e:#}"))
                };
            }
        }
    }

    fn start(&mut self, entry: &rdm_library::Entry) -> Result<()> {
        std::fs::create_dir_all(&entry.dir)
            .with_context(|| format!("can't use folder {}", entry.dir.display()))?;
        let id = entry.id;
        let tracker = Tracker::resume(&self.lib, id, None, entry.options.clone())?;
        let connections = self.lib.prefs().connections.unwrap_or(4);
        let req = entry.request(&self.lib.sites(), connections);
        let (control, mut events, handle) = self.dl.start(req).into_parts();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            while let Some(ev) = events.recv().await {
                let _ = tx.send(Msg::Event(id, ev));
            }
            let result = handle
                .await
                .unwrap_or_else(|e| Err(Error::Internal(format!("download task failed: {e}"))));
            let _ = tx.send(Msg::Done(id, result));
        });
        let live = Live {
            downloaded: entry.saved_bytes().unwrap_or(0),
            total: entry.total,
            ..Live::default()
        };
        self.running.insert(
            id,
            Run {
                control,
                tracker,
                live,
                for_now: false,
                relink: None,
            },
        );
        Ok(())
    }

    fn on_msg(&mut self, m: Msg) {
        match m {
            Msg::Event(id, ev) => {
                let Some(r) = self.running.get_mut(&id) else {
                    return;
                };
                match ev {
                    Event::Started {
                        file_name,
                        total,
                        resumed_from,
                        ..
                    } => {
                        r.live.total = total;
                        r.live.downloaded = resumed_from;
                        // The same file is running in another window.
                        if r.tracker
                            .started(&file_name, total)
                            .is_err_and(|e| e.is::<Busy>())
                        {
                            r.control.pause();
                        }
                    }
                    Event::Progress(p) => {
                        r.live.downloaded = p.downloaded;
                        r.live.total = p.total.or(r.live.total);
                        r.live.speed = p.bytes_per_sec;
                        r.live.connections = p.connections;
                        if p.connections > 0 {
                            r.live.note = None;
                        }
                    }
                    Event::Retrying { attempt, reason, .. } => {
                        r.live.note = Some(format!("retry {attempt}: {reason}"));
                    }
                    _ => {}
                }
            }
            Msg::Done(id, result) => {
                let Some(r) = self.running.remove(&id) else { return };
                if r.for_now {
                    r.tracker.finish_for_now(&result);
                } else {
                    r.tracker.finish(&result);
                }
                if let (Some(url), Err(Error::Paused)) = (r.relink, &result) {
                    let _ = self.lib.update(|l| {
                        if let Some(e) = l.get_mut(id) {
                            e.url = url;
                        }
                        l.enqueue_first(id);
                    });
                }
            }
        }
    }
}

/// What identifies the program file, to notice that an update replaced it.
fn stamp(exe: &Path) -> Option<(u64, SystemTime)> {
    let m = std::fs::metadata(exe).ok()?;
    Some((m.len(), m.modified().ok()?))
}

async fn run(lib: Library, me: PathBuf) -> Result<()> {
    let lib = lib.as_service();
    // One that is just ending (after an update) gets a moment.
    let until = Instant::now() + Duration::from_secs(5);
    let claim = loop {
        match lib.claim_service()? {
            Some(c) => break c,
            None if Instant::now() < until => tokio::time::sleep(Duration::from_millis(100)).await,
            None => bail!("the rdm service is already running"),
        }
    };
    let cfg = HostConfig::load()?;
    let env = HostEnv {
        library: Some(lib.clone()),
        service: true,
        ..HostEnv::system(None)
    };
    let hub = Hub::new(cfg, env, Downloader::new)?;
    let mut listener = Listener::bind(&lib)?;
    let (mut runner, mut rx) = Runner::new(lib, hub.downloader().clone());
    let program = stamp(&me);
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut ticks = 0u64;
    let mut restart = false;
    println!("The rdm service is running. Press Ctrl-C to stop it.");
    let stop = crate::stop_asked();
    tokio::pin!(stop);
    while !(runner.stopping && runner.running.is_empty()) {
        tokio::select! {
            Some(m) = rx.recv() => runner.on_msg(m),
            c = listener.accept() => match c {
                Ok(stream) => {
                    let hub = hub.clone();
                    tokio::spawn(async move {
                        if let Err(e) = relay::serve_client(hub, stream).await {
                            tracing::warn!(error = %format!("{e:#}"), "browser connection");
                        }
                    });
                }
                Err(e) => {
                    tracing::warn!(error = %e, "accepting a browser connection");
                    tokio::time::sleep(TICK).await;
                }
            },
            _ = tick.tick() => {
                hub.tick();
                runner.tick(hub.held());
                // Once an hour, though a look is due only once a day.
                if ticks.is_multiple_of(7200) {
                    hub.update_daily();
                }
                ticks += 1;
                if ticks.is_multiple_of(20) && runner.running.is_empty() && !hub.busy() {
                    let now = stamp(&me);
                    if now.is_some() && now != program {
                        restart = true;
                        break;
                    }
                }
            }
            _ = &mut stop, if !runner.stopping => runner.stopping = true,
        }
        if runner.stopping {
            break;
        }
    }
    runner.stop_for_now();
    let drain = async {
        while !runner.running.is_empty() {
            match rx.recv().await {
                Some(m) => runner.on_msg(m),
                None => break,
            }
        }
    };
    let (drained, ()) = tokio::join!(tokio::time::timeout(STOP_GRACE, drain), hub.shutdown());
    if drained.is_err() {
        tracing::warn!("some downloads did not stop in time");
    }
    rdm_library::notify::flush();
    drop(claim);
    if restart {
        service::spawn(&me)?;
    }
    // Browsers still connected are let go by the end of the program.
    Ok(())
}

/// `rdm --background LINK...`: puts links in the queue for the service.
pub(crate) fn enqueue(lib: &Library, links: Vec<(String, PathBuf, Option<String>, Options)>) -> Result<()> {
    lib.update(|l| {
        for (url, dir, name, options) in links {
            let id = l
                .find_unfinished(&url, &dir, name.as_deref())
                .unwrap_or_else(|| l.add(url, dir, name, options));
            l.enqueue(id);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rdm_library::Status;
    use rdm_testserver::{Behavior, TestServer};
    use sha2::{Digest, Sha256};

    struct Setup {
        _home: tempfile::TempDir,
        lib: Library,
        runner: Runner,
        rx: mpsc::UnboundedReceiver<Msg>,
        dir: PathBuf,
    }

    fn setup() -> Setup {
        let home = tempfile::tempdir().unwrap();
        let lib = Library::at(home.path().join("rdm")).unwrap().as_service();
        let dl = Downloader::new(rdm_host::host::engine_config(&HostConfig {
            allow_private: true,
            ..HostConfig::default()
        }))
        .unwrap();
        let (runner, rx) = Runner::new(lib.clone(), dl);
        Setup {
            dir: home.path().join("dl"),
            _home: home,
            lib,
            runner,
            rx,
        }
    }

    impl Setup {
        /// Ticks and handles messages until `f` holds.
        async fn until(&mut self, hold: bool, f: impl Fn(&Self) -> bool) {
            let end = Instant::now() + Duration::from_secs(20);
            while !f(self) {
                assert!(
                    Instant::now() < end,
                    "timed out: {:?}",
                    self.lib.load().unwrap().downloads
                );
                self.runner.tick(hold);
                let wait = tokio::time::timeout(Duration::from_millis(50), self.rx.recv());
                if let Ok(Some(m)) = wait.await {
                    self.runner.on_msg(m);
                }
                while let Ok(m) = self.rx.try_recv() {
                    self.runner.on_msg(m);
                }
            }
        }

        fn status(&self, id: u64) -> Status {
            self.lib.load().unwrap().get(id).unwrap().status
        }

        fn add(&self, url: String, limit: Option<u32>) -> u64 {
            let options = Options {
                limit,
                ..Options::default()
            };
            enqueue(&self.lib, vec![(url.clone(), self.dir.clone(), None, options)]).unwrap();
            let l = self.lib.load().unwrap();
            l.downloads.iter().find(|e| e.url == url).unwrap().id
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_download_that_cannot_start_says_why() {
        let mut s = setup();
        // A file where its folder should be, as with a missing drive.
        std::fs::write(&s.dir, b"").unwrap();
        let id = s.add("http://127.0.0.1:9/x.bin".into(), None);
        s.runner.tick(false);
        let l = s.lib.load().unwrap();
        let e = l.get(id).unwrap();
        assert_eq!((e.status, e.queue), (Status::Failed, None));
        assert!(
            e.error.as_deref().unwrap().contains("can't use folder"),
            "{:?}",
            e.error
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_queue_runs_in_order_within_the_limit_and_finishes() {
        let srv = TestServer::start(Behavior::sized(1 << 20)).await;
        let mut s = setup();
        let mut p = s.lib.prefs();
        p.max_active = Some(2);
        s.lib.save_prefs(&p).unwrap();
        let ids: Vec<u64> = (0..5)
            .map(|i| s.add(srv.url(&format!("/file/{i}.bin")), Some(4 << 20)))
            .collect();
        s.runner.tick(false);
        let mut first: Vec<u64> = s.runner.running.keys().copied().collect();
        first.sort();
        assert_eq!(first, ids[..2]);
        s.until(false, |s| ids.iter().all(|&i| s.status(i) == Status::Done))
            .await;
        for i in 0..5 {
            let f = std::fs::read(s.dir.join(format!("{i}.bin"))).unwrap();
            assert_eq!(hex::encode(Sha256::digest(f)), srv.sha256());
        }
        assert!(s.lib.load().unwrap().queued().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_schedule_and_stopping_keep_the_place_but_pausing_does_not() {
        let srv = TestServer::start(Behavior::sized(8 << 20)).await;
        let mut s = setup();
        let id = s.add(srv.file_url(), Some(1 << 20));
        s.until(false, |s| {
            s.runner.running.get(&id).is_some_and(|r| r.live.downloaded > 0)
        })
        .await;
        let _claim = s.lib.claim_service().unwrap();
        s.runner.tick(false);
        assert!(s.lib.live()[&id].downloaded > 0);

        s.until(true, |s| s.runner.running.is_empty()).await;
        assert_eq!(s.status(id), Status::Paused);
        assert_eq!(s.lib.load().unwrap().queued(), [id]);

        s.until(false, |s| s.runner.running.contains_key(&id)).await;
        s.lib.send_control(&Control::Pause { id }).unwrap();
        s.until(false, |s| s.runner.running.is_empty()).await;
        assert!(s.lib.load().unwrap().queued().is_empty());
        s.runner.tick(false);
        assert!(s.runner.running.is_empty(), "went on after /pause");
        assert!(s.lib.live().is_empty());

        // A new link for a running download, then stopping the service.
        s.lib.update(|l| l.enqueue(id)).unwrap();
        s.until(false, |s| s.runner.running.contains_key(&id)).await;
        let url = srv.url("/file?new=1");
        s.lib
            .send_control(&Control::Relink { id, url: url.clone() })
            .unwrap();
        s.until(false, |s| s.lib.load().unwrap().get(id).unwrap().url == url)
            .await;
        s.until(false, |s| s.runner.running.contains_key(&id)).await;
        s.lib.send_control(&Control::StopService).unwrap();
        s.until(false, |s| s.runner.stopping && s.runner.running.is_empty())
            .await;
        assert_eq!(s.lib.load().unwrap().queued(), [id]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_download_that_fails_leaves_the_queue() {
        let mut s = setup();
        let id = s.add("not a link".into(), None);
        s.until(false, |s| s.status(id) == Status::Failed).await;
        assert!(s.lib.load().unwrap().queued().is_empty());
    }
}
