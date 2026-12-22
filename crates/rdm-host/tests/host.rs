//! End-to-end host sessions over an in-memory pipe, against the mock server.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rdm_host::frame::{read_frame, write_frame};
use rdm_host::proto::Outgoing;
use rdm_host::{HostConfig, HostEnv, serve_with};
use rdm_library::{Library, Source, Status};
use rdm_testserver::{Behavior, TestServer};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{DuplexStream, ReadHalf, WriteHalf};
use tokio::task::JoinHandle;

/// The host's surroundings in a test: its own download list and settings
/// file, a folder window that answers with `pick`, and a launcher that only
/// counts how often it was asked.
struct World {
    home: tempfile::TempDir,
    pick: Arc<Mutex<Option<PathBuf>>>,
    launches: Arc<Mutex<u32>>,
}

impl World {
    fn new() -> Self {
        Self {
            home: tempfile::tempdir().unwrap(),
            pick: Arc::default(),
            launches: Arc::default(),
        }
    }

    fn library(&self) -> Library {
        Library::at(self.home.path().join("rdm")).unwrap()
    }

    fn config_path(&self) -> PathBuf {
        self.home.path().join("host.json")
    }

    fn env(&self) -> HostEnv {
        let pick = self.pick.clone();
        let launches = self.launches.clone();
        HostEnv {
            library: Some(self.library()),
            config_path: Some(self.config_path()),
            pick_folder: Arc::new(move |_| pick.lock().unwrap().clone()),
            open_tui: Arc::new(move || {
                *launches.lock().unwrap() += 1;
                Ok(())
            }),
            update_exe: None,
            service: false,
        }
    }
}

struct Browser {
    tx: Option<WriteHalf<DuplexStream>>,
    rx: ReadHalf<DuplexStream>,
    session: JoinHandle<anyhow::Result<()>>,
    world: World,
}

impl Browser {
    fn connect(cfg: HostConfig) -> Self {
        Self::connect_in(cfg, World::new())
    }

    fn connect_in(cfg: HostConfig, world: World) -> Self {
        let (browser, host) = tokio::io::duplex(64 << 10);
        let (hr, hw) = tokio::io::split(host);
        let session = tokio::spawn(serve_with(hr, hw, cfg, world.env(), rdm_core::Downloader::new));
        let (rx, tx) = tokio::io::split(browser);
        Self {
            tx: Some(tx),
            rx,
            session,
            world,
        }
    }

    async fn send(&mut self, v: Value) {
        self.send_raw(&serde_json::to_vec(&v).unwrap()).await;
    }

    async fn send_raw(&mut self, bytes: &[u8]) {
        write_frame(self.tx.as_mut().unwrap(), bytes).await.unwrap();
    }

    async fn recv(&mut self) -> Outgoing {
        let f = tokio::time::timeout(Duration::from_secs(30), read_frame(&mut self.rx))
            .await
            .expect("host answered in time")
            .unwrap()
            .expect("host still connected");
        serde_json::from_slice(&f).unwrap()
    }

    /// Skips messages until one matches.
    async fn until(&mut self, mut f: impl FnMut(&Outgoing) -> bool) -> Outgoing {
        loop {
            let m = self.recv().await;
            if f(&m) {
                return m;
            }
        }
    }

    /// Waits for the final message of download `id`.
    async fn outcome(&mut self, id: &str) -> Outgoing {
        self.until(|m| match m {
            Outgoing::Finished { id: i, .. }
            | Outgoing::Failed { id: i, .. }
            | Outgoing::Paused { id: i, .. }
            | Outgoing::Cancelled { id: i } => i == id,
            _ => false,
        })
        .await
    }

    /// Closes the pipe like a browser shutting down, and waits for the host.
    async fn disconnect(mut self) -> World {
        use tokio::io::AsyncWriteExt;
        // The read half keeps the stream alive, so close the write side
        // explicitly for the host to see end-of-file.
        self.tx.take().unwrap().shutdown().await.unwrap();
        tokio::time::timeout(Duration::from_secs(30), self.session)
            .await
            .expect("host exited")
            .unwrap()
            .unwrap();
        self.world
    }
}

fn cfg(dir: &Path) -> HostConfig {
    HostConfig {
        download_dir: dir.to_owned(),
        connections: 4,
        max_connections: 4,
        max_jobs: 3,
        rate_limit: None,
        allow_private: true,
        folders: Vec::new(),
    }
}

#[tokio::test]
async fn ping_lists_features_and_folders() {
    let dir = tempfile::tempdir().unwrap();
    let mut b = Browser::connect(cfg(dir.path()));
    b.send(json!({"type": "ping"})).await;
    match b.recv().await {
        Outgoing::Pong {
            features, folders, ..
        } => {
            for f in ["setLimit", "folders", "openTui"] {
                assert!(features.iter().any(|x| x == f), "{features:?}");
            }
            assert_eq!(folders, vec![dir.path().display().to_string()]);
        }
        m => panic!("{m:?}"),
    }
    b.disconnect().await;
}

#[tokio::test]
async fn picked_folders_are_allowed_and_others_refused() {
    let srv = TestServer::start(Behavior::sized(64 << 10)).await;
    let dir = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let world = World::new();
    let mut b = Browser::connect_in(cfg(dir.path()), world);

    // A folder nobody picked is refused, so a web page can't choose one.
    let target = other.path().display().to_string();
    b.send(json!({"type": "download", "id": "x", "url": srv.file_url(), "dir": target}))
        .await;
    match b.outcome("x").await {
        Outgoing::Failed { error, .. } => assert!(error.contains("isn't allowed"), "{error}"),
        m => panic!("{m:?}"),
    }
    assert!(files(other.path()).is_empty());

    // Picked in the folder window: now it works.
    *b.world.pick.lock().unwrap() = Some(other.path().to_owned());
    b.send(json!({"type": "chooseFolder", "purpose": "pick"})).await;
    match b.until(|m| matches!(m, Outgoing::Folders { .. })).await {
        Outgoing::Folders { chosen, folders, .. } => {
            assert_eq!(chosen.as_deref(), Some(target.as_str()));
            assert!(folders.contains(&target), "{folders:?}");
        }
        m => panic!("{m:?}"),
    }
    b.send(json!({"type": "download", "id": "y", "url": srv.file_url(), "dir": target}))
        .await;
    match b.outcome("y").await {
        // Compare by what is in the folder, not by path text: Windows can
        // spell one folder two ways (RUNNER~1 and runneradmin).
        Outgoing::Finished { path, .. } => {
            assert_eq!(files(other.path()), vec!["file"], "{path}");
            assert!(files(dir.path()).is_empty(), "{path}");
        }
        m => panic!("{m:?}"),
    }
    let world = b.disconnect().await;
    // Remembered for the next session.
    let saved = HostConfig::load_from(&world.config_path()).unwrap();
    assert!(saved.allowed(other.path()).is_some());
}

#[tokio::test]
async fn download_folder_can_be_changed_and_cancelling_the_window_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let new_default = tempfile::tempdir().unwrap();
    let mut b = Browser::connect(cfg(dir.path()));

    // Cancelled window: nothing changes.
    b.send(json!({"type": "chooseFolder", "purpose": "default"}))
        .await;
    match b.until(|m| matches!(m, Outgoing::Folders { .. })).await {
        Outgoing::Folders {
            chosen, download_dir, ..
        } => {
            assert_eq!(chosen, None);
            assert_eq!(download_dir, dir.path().display().to_string());
        }
        m => panic!("{m:?}"),
    }

    *b.world.pick.lock().unwrap() = Some(new_default.path().to_owned());
    b.send(json!({"type": "chooseFolder", "purpose": "default"}))
        .await;
    match b.until(|m| matches!(m, Outgoing::Folders { .. })).await {
        Outgoing::Folders {
            download_dir,
            folders,
            ..
        } => {
            assert_eq!(download_dir, new_default.path().display().to_string());
            // The old one stays available.
            assert!(folders.contains(&dir.path().display().to_string()), "{folders:?}");
        }
        m => panic!("{m:?}"),
    }
    // And can be made the default again from the list.
    b.send(json!({"type": "setDefaultDir", "dir": dir.path().display().to_string()}))
        .await;
    match b.until(|m| matches!(m, Outgoing::Folders { .. })).await {
        Outgoing::Folders { download_dir, .. } => assert_eq!(download_dir, dir.path().display().to_string()),
        m => panic!("{m:?}"),
    }
    b.send(json!({"type": "setDefaultDir", "dir": "Z:\\never-picked"}))
        .await;
    assert!(matches!(b.recv().await, Outgoing::Error { .. }));
    b.disconnect().await;
}

#[tokio::test]
async fn browser_downloads_show_in_the_rdm_list() {
    let srv = TestServer::start(slow()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut b = Browser::connect(cfg(dir.path()));
    b.send(json!({"type": "download", "id": "v", "url": srv.file_url()}))
        .await;
    b.until(|m| matches!(m, Outgoing::Progress { .. })).await;
    // While it runs, rdm sees it as running elsewhere (in the browser).
    let lib = b.world.library();
    let list = lib.load().unwrap();
    let e = &list.downloads[0];
    assert_eq!(e.source, Source::Browser);
    assert_eq!(e.file_name.as_deref(), Some("file"));
    assert_eq!(lib.effective(e), Status::Downloading);
    assert!(lib.is_running(e.id));

    b.send(json!({"type": "pause", "id": "v"})).await;
    assert!(matches!(b.outcome("v").await, Outgoing::Paused { .. }));
    let e = lib.load().unwrap().downloads[0].clone();
    assert_eq!(e.status, Status::Paused);
    assert!(!lib.is_running(e.id));

    b.send(json!({"type": "cancel", "id": "v"})).await;
    assert!(matches!(b.outcome("v").await, Outgoing::Cancelled { .. }));
    assert!(lib.load().unwrap().downloads.is_empty());
    b.disconnect().await;
}

#[tokio::test]
async fn the_rdm_manager_can_control_browser_downloads() {
    use rdm_library::Control;
    let srv = TestServer::start(slow()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut b = Browser::connect(cfg(dir.path()));
    b.send(json!({"type": "download", "id": "m", "url": srv.file_url()}))
        .await;
    b.until(|m| matches!(m, Outgoing::Progress { downloaded, .. } if *downloaded > 0))
        .await;
    let lib = b.world.library();
    let id = lib.load().unwrap().downloads[0].id;

    // Pause from the manager: the extension hears "paused" as usual.
    lib.send_control(&Control::Pause { id }).unwrap();
    assert!(matches!(b.outcome("m").await, Outgoing::Paused { .. }));

    // A request for a download this host doesn't know is left alone.
    let other = lib.send_control(&Control::Pause { id: id + 100 }).unwrap();

    // Resume from the manager: the host still has the request (and its
    // cookies), so it continues where it stopped.
    lib.send_control(&Control::Resume { id }).unwrap();
    match b.until(|m| matches!(m, Outgoing::Started { .. })).await {
        Outgoing::Started { resumed_from, .. } => assert!(resumed_from > 0),
        m => panic!("{m:?}"),
    }

    // Change the speed from the manager.
    lib.send_control(&Control::SetLimit {
        id,
        limit: Some(1 << 20),
    })
    .unwrap();
    match b.until(|m| matches!(m, Outgoing::Limit { .. })).await {
        Outgoing::Limit { rate_limit, .. } => assert_eq!(rate_limit, Some(1 << 20)),
        m => panic!("{m:?}"),
    }

    // Delete from the manager.
    lib.send_control(&Control::Cancel { id }).unwrap();
    assert!(matches!(b.outcome("m").await, Outgoing::Cancelled { .. }));
    assert!(lib.load().unwrap().downloads.is_empty());
    assert_eq!(files(dir.path()), Vec::<String>::new());
    assert!(other.exists(), "took a request meant for another process");
    b.disconnect().await;
}

#[tokio::test]
async fn open_tui_starts_one_window() {
    let dir = tempfile::tempdir().unwrap();
    let mut b = Browser::connect(cfg(dir.path()));
    b.send(json!({"type": "openTui"})).await;
    assert_eq!(b.recv().await, Outgoing::TuiOpened { already_open: false });
    assert_eq!(*b.world.launches.lock().unwrap(), 1);
    // A manager window is open (it holds the lock): don't start another.
    let _tui = b.world.library().claim_tui().unwrap().unwrap();
    b.send(json!({"type": "openTui"})).await;
    assert_eq!(b.recv().await, Outgoing::TuiOpened { already_open: true });
    assert_eq!(*b.world.launches.lock().unwrap(), 1);
    b.disconnect().await;
}

fn sha_file(p: &Path) -> String {
    hex::encode(Sha256::digest(std::fs::read(p).unwrap()))
}

fn files(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

/// 4 MiB at 256 KiB/s per connection: long enough to pause mid-way.
fn slow() -> Behavior {
    Behavior {
        throttle: Some(256 << 10),
        ..Behavior::sized(4 << 20)
    }
}

/// Bytes reported in the latest progress message for `id`, after `secs`.
async fn progress_after(b: &mut Browser, id: &str, secs: f64) -> u64 {
    let end = tokio::time::Instant::now() + Duration::from_secs_f64(secs);
    let mut last = 0;
    while tokio::time::Instant::now() < end {
        if let Ok(Outgoing::Progress {
            id: i, downloaded, ..
        }) = tokio::time::timeout_at(end, b.recv()).await.map_err(|_| ())
            && i == id
        {
            last = downloaded;
        }
    }
    last
}

#[tokio::test]
async fn speed_limit_is_applied_and_can_be_changed_while_running() {
    let srv = TestServer::start(Behavior::sized(8 << 20)).await;
    let dir = tempfile::tempdir().unwrap();
    let mut b = Browser::connect(cfg(dir.path()));
    b.send(json!({"type": "download", "id": "s", "url": srv.file_url(), "rateLimit": 256 << 10}))
        .await;
    match b.until(|m| matches!(m, Outgoing::Started { .. })).await {
        Outgoing::Started { rate_limit, .. } => assert_eq!(rate_limit, Some(256 << 10)),
        m => panic!("{m:?}"),
    }
    // An unthrottled local server would finish 8 MiB at once; the limit
    // keeps it well under 2 MiB after 1.5 s (allowing for a burst).
    let early = progress_after(&mut b, "s", 1.5).await;
    assert!(early < 2 << 20, "limit not applied: {early} bytes in 1.5 s");

    // Lift the limit while it runs. The same job carries on at full speed:
    // it is not paused and started again.
    b.send(json!({"type": "setLimit", "id": "s", "rateLimit": null}))
        .await;
    match b.until(|m| matches!(m, Outgoing::Limit { .. })).await {
        Outgoing::Limit { rate_limit, .. } => assert_eq!(rate_limit, None),
        m => panic!("{m:?}"),
    }
    let lifted = tokio::time::Instant::now();
    loop {
        match b.recv().await {
            Outgoing::Finished { path, .. } => {
                assert_eq!(sha_file(Path::new(&path)), srv.sha256());
                break;
            }
            m @ (Outgoing::Started { .. } | Outgoing::Paused { .. } | Outgoing::Failed { .. }) => {
                panic!("a speed change must not restart the download: {m:?}")
            }
            _ => {}
        }
    }
    // 8 MiB at the old 256 KiB/s would have taken half a minute.
    assert!(
        lifted.elapsed() < Duration::from_secs(10),
        "{:?}",
        lifted.elapsed()
    );
    b.disconnect().await;
}

#[tokio::test]
async fn pause_after_a_speed_change_stays_paused() {
    let srv = TestServer::start(slow()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut b = Browser::connect(cfg(dir.path()));
    b.send(json!({"type": "download", "id": "p", "url": srv.file_url()}))
        .await;
    b.until(|m| matches!(m, Outgoing::Progress { .. })).await;
    b.send(json!({"type": "setLimit", "id": "p", "rateLimit": 1 << 20}))
        .await;
    b.send(json!({"type": "pause", "id": "p"})).await;
    assert!(matches!(b.outcome("p").await, Outgoing::Paused { .. }));
    // Nothing starts again by itself.
    let next = tokio::time::timeout(Duration::from_millis(800), async {
        loop {
            if let m @ Outgoing::Started { .. } = b.recv().await {
                return m;
            }
        }
    })
    .await;
    assert!(next.is_err(), "restarted after an explicit pause: {next:?}");
    // The new limit is kept for when it resumes.
    b.send(json!({"type": "resume", "id": "p"})).await;
    match b.until(|m| matches!(m, Outgoing::Started { .. })).await {
        Outgoing::Started { rate_limit, .. } => assert_eq!(rate_limit, Some(1 << 20)),
        m => panic!("{m:?}"),
    }
    b.disconnect().await;
}

#[tokio::test]
async fn ping_reports_version_and_folder() {
    let dir = tempfile::tempdir().unwrap();
    let mut b = Browser::connect(cfg(dir.path()));
    b.send(json!({"type": "ping"})).await;
    match b.recv().await {
        Outgoing::Pong {
            version,
            download_dir,
            ..
        } => {
            assert_eq!(version, env!("CARGO_PKG_VERSION"));
            assert_eq!(download_dir, dir.path().display().to_string());
        }
        m => panic!("{m:?}"),
    }
    b.disconnect().await;
}

#[tokio::test]
async fn download_with_browser_cookies() {
    let srv = TestServer::start(Behavior {
        require_cookie: Some("sid=abc; theme=dark".into()),
        ..Behavior::sized(3 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let mut b = Browser::connect(cfg(dir.path()));
    b.send(json!({
        "type": "download", "id": "d1", "url": srv.file_url(),
        "fileName": "report.bin",
        "cookies": "sid=abc; theme=dark",
        "referrer": "https://example.com/page",
        "userAgent": "Mozilla/5.0 test",
    }))
    .await;
    match b.until(|m| matches!(m, Outgoing::Started { .. })).await {
        Outgoing::Started { file_name, total, .. } => {
            assert_eq!(file_name, "report.bin");
            assert_eq!(total, Some(3 << 20));
        }
        _ => unreachable!(),
    }
    match b.outcome("d1").await {
        Outgoing::Finished { path, bytes, .. } => {
            assert_eq!(bytes, 3 << 20);
            assert_eq!(sha_file(Path::new(&path)), srv.sha256());
        }
        m => panic!("{m:?}"),
    }
    let s = srv.stats();
    assert_eq!(
        s.with_cookie.load(Ordering::SeqCst),
        s.requests.load(Ordering::SeqCst)
    );
    assert_eq!(
        s.with_referer.load(Ordering::SeqCst),
        s.requests.load(Ordering::SeqCst)
    );
    assert_eq!(files(dir.path()), ["report.bin"]);
    b.disconnect().await;
}

#[tokio::test]
async fn pause_and_resume_in_one_session() {
    let srv = TestServer::start(slow()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut b = Browser::connect(cfg(dir.path()));
    b.send(json!({"type": "download", "id": "p", "url": srv.file_url()}))
        .await;
    b.until(|m| matches!(m, Outgoing::Progress { downloaded, .. } if *downloaded > 0))
        .await;
    b.send(json!({"type": "pause", "id": "p"})).await;
    let paused_at = match b.outcome("p").await {
        Outgoing::Paused { downloaded, .. } => downloaded,
        m => panic!("{m:?}"),
    };
    assert!(paused_at > 0);
    assert_eq!(files(dir.path()), ["file.part", "file.part.rdm"]);

    srv.update(|b| b.throttle = None);
    b.send(json!({"type": "resume", "id": "p"})).await;
    match b.until(|m| matches!(m, Outgoing::Started { .. })).await {
        Outgoing::Started { resumed_from, .. } => assert!(resumed_from > 0),
        _ => unreachable!(),
    }
    match b.outcome("p").await {
        Outgoing::Finished { path, .. } => assert_eq!(sha_file(Path::new(&path)), srv.sha256()),
        m => panic!("{m:?}"),
    }
    assert_eq!(files(dir.path()), ["file"]);
    b.disconnect().await;
}

#[tokio::test]
async fn cancel_deletes_partial_data() {
    let srv = TestServer::start(slow()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut b = Browser::connect(cfg(dir.path()));
    b.send(json!({"type": "download", "id": "c", "url": srv.file_url()}))
        .await;
    b.until(|m| matches!(m, Outgoing::Progress { downloaded, .. } if *downloaded > 0))
        .await;
    b.send(json!({"type": "cancel", "id": "c"})).await;
    assert!(matches!(b.outcome("c").await, Outgoing::Cancelled { .. }));
    assert!(files(dir.path()).is_empty(), "{:?}", files(dir.path()));
    b.disconnect().await;
}

#[tokio::test]
async fn cancel_a_paused_download() {
    let srv = TestServer::start(slow()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut b = Browser::connect(cfg(dir.path()));
    b.send(json!({"type": "download", "id": "c", "url": srv.file_url()}))
        .await;
    b.until(|m| matches!(m, Outgoing::Progress { downloaded, .. } if *downloaded > 0))
        .await;
    b.send(json!({"type": "pause", "id": "c"})).await;
    assert!(matches!(b.outcome("c").await, Outgoing::Paused { .. }));
    b.send(json!({"type": "cancel", "id": "c"})).await;
    assert!(matches!(b.outcome("c").await, Outgoing::Cancelled { .. }));
    assert!(files(dir.path()).is_empty(), "{:?}", files(dir.path()));
    b.disconnect().await;
}

#[tokio::test]
async fn extra_downloads_wait_in_a_queue() {
    let srv = TestServer::start(Behavior {
        throttle: Some(1 << 20),
        ..Behavior::sized(2 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let mut b = Browser::connect(HostConfig {
        max_jobs: 1,
        ..cfg(dir.path())
    });
    b.send(json!({"type": "download", "id": "a", "url": srv.url("/file/a.bin")}))
        .await;
    b.send(json!({"type": "download", "id": "b", "url": srv.url("/file/b.bin")}))
        .await;
    let mut queued = false;
    let mut finished = Vec::new();
    while finished.len() < 2 {
        match b.recv().await {
            Outgoing::Queued { id } => {
                assert_eq!(id, "b");
                assert!(finished.is_empty(), "queued after a finish");
                queued = true;
            }
            Outgoing::Started { id, .. } if id == "b" => assert_eq!(finished, ["a"]),
            Outgoing::Finished { id, .. } => finished.push(id),
            Outgoing::Failed { error, .. } => panic!("{error}"),
            _ => {}
        }
    }
    assert!(queued);
    assert_eq!(files(dir.path()), ["a.bin", "b.bin"]);
    b.disconnect().await;
}

#[tokio::test]
async fn cancelling_a_queued_download() {
    let srv = TestServer::start(slow()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut b = Browser::connect(HostConfig {
        max_jobs: 1,
        ..cfg(dir.path())
    });
    b.send(json!({"type": "download", "id": "a", "url": srv.url("/file/a.bin")}))
        .await;
    b.send(json!({"type": "download", "id": "b", "url": srv.url("/file/b.bin")}))
        .await;
    b.until(|m| matches!(m, Outgoing::Queued { id } if id == "b"))
        .await;
    b.send(json!({"type": "cancel", "id": "b"})).await;
    assert!(matches!(b.outcome("b").await, Outgoing::Cancelled { .. }));
    b.send(json!({"type": "cancel", "id": "a"})).await;
    assert!(matches!(b.outcome("a").await, Outgoing::Cancelled { .. }));
    b.disconnect().await;
}

#[tokio::test]
async fn the_same_file_twice_is_refused_not_corrupted() {
    let srv = TestServer::start(slow()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut b = Browser::connect(cfg(dir.path()));
    b.send(json!({"type": "download", "id": "a", "url": srv.file_url()}))
        .await;
    b.until(|m| matches!(m, Outgoing::Progress { downloaded, .. } if *downloaded > 0))
        .await;
    // Same link, same folder, while the first runs: both would write the
    // same partial file.
    b.send(json!({"type": "download", "id": "b", "url": srv.file_url()}))
        .await;
    match b.outcome("b").await {
        Outgoing::Failed { error, .. } => assert!(error.contains("already downloading"), "{error}"),
        m => panic!("{m:?}"),
    }
    b.send(json!({"type": "pause", "id": "a"})).await;
    b.outcome("a").await;
    // Once it stopped, sending it again resumes it.
    b.send(json!({"type": "download", "id": "c", "url": srv.file_url()}))
        .await;
    match b.until(|m| matches!(m, Outgoing::Started { .. })).await {
        Outgoing::Started { resumed_from, .. } => assert!(resumed_from > 0),
        m => panic!("{m:?}"),
    }
    b.disconnect().await;
}

#[tokio::test]
async fn browser_closing_pauses_and_next_session_resumes() {
    let srv = TestServer::start(slow()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut b = Browser::connect(cfg(dir.path()));
    let start = json!({"type": "download", "id": "r", "url": srv.file_url()});
    b.send(start.clone()).await;
    b.until(|m| matches!(m, Outgoing::Progress { downloaded, .. } if *downloaded > 0))
        .await;
    b.disconnect().await;
    assert_eq!(files(dir.path()), ["file.part", "file.part.rdm"]);

    srv.update(|b| b.throttle = None);
    let mut b = Browser::connect(cfg(dir.path()));
    b.send(start).await;
    match b.until(|m| matches!(m, Outgoing::Started { .. })).await {
        Outgoing::Started { resumed_from, .. } => assert!(resumed_from > 0),
        _ => unreachable!(),
    }
    match b.outcome("r").await {
        Outgoing::Finished { path, .. } => assert_eq!(sha_file(Path::new(&path)), srv.sha256()),
        m => panic!("{m:?}"),
    }
    b.disconnect().await;
}

#[tokio::test]
async fn discard_from_an_earlier_session_stays_in_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let dl = dir.path().join("dl");
    std::fs::create_dir(&dl).unwrap();
    std::fs::write(dl.join("old.iso.part"), b"x").unwrap();
    std::fs::write(dl.join("old.iso.part.rdm"), b"{}").unwrap();
    std::fs::write(dir.path().join("outside.part"), b"x").unwrap();
    let mut b = Browser::connect(cfg(&dl));
    b.send(json!({"type": "cancel", "id": "x", "fileName": "old.iso"}))
        .await;
    assert!(matches!(b.outcome("x").await, Outgoing::Cancelled { .. }));
    assert!(files(&dl).is_empty());
    b.send(json!({"type": "cancel", "id": "y", "fileName": "../outside"}))
        .await;
    b.outcome("y").await;
    assert!(dir.path().join("outside.part").exists());
    b.disconnect().await;
}

#[tokio::test]
async fn private_addresses_are_blocked_by_default() {
    let srv = TestServer::start(Behavior::sized(1000)).await;
    let dir = tempfile::tempdir().unwrap();
    let mut b = Browser::connect(HostConfig {
        allow_private: false,
        ..cfg(dir.path())
    });
    b.send(json!({"type": "download", "id": "s", "url": srv.file_url()}))
        .await;
    match b.outcome("s").await {
        Outgoing::Failed { error, .. } => assert!(error.contains("blocked"), "{error}"),
        m => panic!("{m:?}"),
    }
    assert_eq!(srv.stats().requests.load(Ordering::SeqCst), 0);
    b.disconnect().await;
}

#[tokio::test]
async fn bad_input_gets_an_error_not_a_crash() {
    let dir = tempfile::tempdir().unwrap();
    let mut b = Browser::connect(cfg(dir.path()));
    b.send_raw(b"not json").await;
    assert!(matches!(b.recv().await, Outgoing::Error { id: None, .. }));
    b.send(json!({"type": "download", "id": "../x", "url": "https://example.com/"}))
        .await;
    assert!(matches!(b.recv().await, Outgoing::Error { id: None, .. }));
    // Header injection through the cookie string.
    b.send(
        json!({"type": "download", "id": "h", "url": "https://example.com/",
                  "cookies": "a=1\r\nX-Evil: 1"}),
    )
    .await;
    assert!(matches!(b.recv().await, Outgoing::Failed { .. }));
    b.send(json!({"type": "pause", "id": "nope"})).await;
    assert!(matches!(b.recv().await, Outgoing::Error { .. }));
    // Still alive.
    b.send(json!({"type": "ping"})).await;
    assert!(matches!(b.recv().await, Outgoing::Pong { .. }));
    b.disconnect().await;
}

#[tokio::test]
async fn oversized_frame_ends_the_session_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let mut b = Browser::connect(cfg(dir.path()));
    use tokio::io::AsyncWriteExt;
    let tx = b.tx.as_mut().unwrap();
    tx.write_all(&u32::MAX.to_ne_bytes()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), &mut b.session)
        .await
        .expect("host exited")
        .unwrap()
        .unwrap();
}

/// The real binary over real stdio, the way a browser runs it.
#[test]
fn binary_speaks_native_messaging_on_stdio() {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    let dir = tempfile::tempdir().unwrap();
    let conf = dir.path().join("host.json");
    std::fs::write(
        &conf,
        serde_json::to_vec(&json!({"downloadDir": dir.path()})).unwrap(),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_rdm-host"))
        .arg("chrome-extension://pknafknpfgklbjopbclhcoadpjdkpngi/")
        .arg("--parent-window=0")
        .env(rdm_host::config::CONFIG_ENV, &conf)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let msg = br#"{"type":"ping"}"#;
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(&(msg.len() as u32).to_ne_bytes()).unwrap();
    stdin.write_all(msg).unwrap();
    stdin.flush().unwrap();
    let mut out = child.stdout.take().unwrap();
    let mut len = [0u8; 4];
    out.read_exact(&mut len).unwrap();
    let mut body = vec![0; u32::from_ne_bytes(len) as usize];
    out.read_exact(&mut body).unwrap();
    let pong: Outgoing = serde_json::from_slice(&body).unwrap();
    assert!(matches!(pong, Outgoing::Pong { .. }), "{pong:?}");
    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success());
    let mut rest = Vec::new();
    out.read_to_end(&mut rest).unwrap();
    assert!(rest.is_empty(), "nothing but protocol on stdout");
}

fn schedule_all_day(lib: &Library, on: bool) {
    use rdm_library::schedule::{Action, Rule};
    let mut p = lib.prefs();
    p.schedule = if on {
        vec![Rule {
            action: Action::Pause,
            from: 0,
            to: 24 * 60,
            days: 0x7f,
        }]
    } else {
        Vec::new()
    };
    lib.save_prefs(&p).unwrap();
}

/// The schedule pauses a browser download and lets it go on, keeping what
/// it has, without the browser asking again.
#[tokio::test(flavor = "multi_thread")]
async fn the_schedule_pauses_and_continues_a_download() {
    let srv = TestServer::start(Behavior::sized(4 << 20)).await;
    let dir = tempfile::tempdir().unwrap();
    let mut b = Browser::connect(cfg(dir.path()));
    let lib = b.world.library();
    b.send(json!({"type": "download", "id": "a", "url": srv.file_url(), "rateLimit": 1 << 20}))
        .await;
    b.until(|m| matches!(m, Outgoing::Progress { downloaded, .. } if *downloaded > 0))
        .await;
    schedule_all_day(&lib, true);
    b.until(|m| matches!(m, Outgoing::Queued { .. })).await;
    b.send(json!({"type": "setLimit", "id": "a", "rateLimit": null}))
        .await;
    // New downloads wait too.
    b.send(json!({"type": "download", "id": "b", "url": srv.url("/file/b.bin")}))
        .await;
    b.until(|m| matches!(m, Outgoing::Queued { id } if id == "b"))
        .await;
    schedule_all_day(&lib, false);
    let m = b
        .until(|m| matches!(m, Outgoing::Started { id, .. } if id == "a"))
        .await;
    let Outgoing::Started { resumed_from, .. } = m else {
        unreachable!()
    };
    assert!(resumed_from > 0, "started over");
    let mut paths = Vec::new();
    for _ in 0..2 {
        match b
            .until(|m| matches!(m, Outgoing::Finished { .. } | Outgoing::Failed { .. }))
            .await
        {
            Outgoing::Finished { path, .. } => paths.push(path),
            m => panic!("{m:?}"),
        }
    }
    for p in paths {
        assert_eq!(
            hex::encode(Sha256::digest(std::fs::read(p).unwrap())),
            srv.sha256()
        );
    }

    // A pause by the user while the schedule holds is a real pause.
    schedule_all_day(&lib, true);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    b.send(json!({"type": "download", "id": "c", "url": srv.url("/file/c.bin")}))
        .await;
    b.until(|m| matches!(m, Outgoing::Queued { id } if id == "c"))
        .await;
    b.send(json!({"type": "pause", "id": "c"})).await;
    assert!(matches!(b.outcome("c").await, Outgoing::Paused { .. }));
    b.disconnect().await;
}

/// Per-site settings apply to browser downloads.
#[tokio::test(flavor = "multi_thread")]
async fn site_settings_apply_to_browser_downloads() {
    use rdm_library::sites::{Site, Sites};
    let srv = TestServer::start(Behavior::sized(6 << 20)).await;
    let dir = tempfile::tempdir().unwrap();
    let site_dir = dir.path().join("site");
    let mut b = Browser::connect(cfg(dir.path()));
    let site = Site {
        connections: Some(2),
        limit: Some(4 << 20),
        dir: Some(site_dir.clone()),
    };
    b.world
        .library()
        .save_sites(&Sites([("127.0.0.1".to_owned(), site)].into()))
        .unwrap();
    b.send(json!({"type": "download", "id": "a", "url": srv.file_url()}))
        .await;
    let mut most = 0;
    let mut limit = None;
    let path = loop {
        match b.recv().await {
            Outgoing::Started { rate_limit, .. } => limit = rate_limit,
            Outgoing::Progress { connections, .. } => most = most.max(connections),
            Outgoing::Finished { path, .. } => break path,
            Outgoing::Failed { error, .. } => panic!("{error}"),
            _ => {}
        }
    };
    assert_eq!(limit, Some(4 << 20));
    assert!((1..=2).contains(&most), "{most} connections");
    // Resolved, because a temp folder can be spelled two ways (RUNNER~1).
    let saved_in = Path::new(&path).parent().unwrap().canonicalize().unwrap();
    assert_eq!(saved_in, site_dir.canonicalize().unwrap(), "{path}");
    b.disconnect().await;
}

/// The popup hears about a newer rdm each time the browser connects, until
/// it is installed.
#[tokio::test]
async fn a_known_update_is_offered_on_connecting() {
    let dir = tempfile::tempdir().unwrap();
    let world = World::new();
    let mut p = world.library().prefs();
    p.update_checked = Some(rdm_library::now()); // no look on the internet
    p.update_available = Some("99.0.0".into());
    world.library().save_prefs(&p).unwrap();
    let env = HostEnv {
        // A source build: Install explains instead of replacing anything.
        update_exe: Some("/x/target/release/rdm-host".into()),
        ..world.env()
    };
    let (browser, host) = tokio::io::duplex(64 << 10);
    let (hr, hw) = tokio::io::split(host);
    let session = tokio::spawn(serve_with(
        hr,
        hw,
        cfg(dir.path()),
        env,
        rdm_core::Downloader::new,
    ));
    let (rx, tx) = tokio::io::split(browser);
    let mut b = Browser {
        tx: Some(tx),
        rx,
        session,
        world,
    };
    b.send(json!({"type": "ping"})).await;
    let Outgoing::Pong { features, .. } = b.recv().await else {
        panic!("no pong")
    };
    assert!(features.iter().any(|f| f == "update"));
    assert_eq!(
        b.recv().await,
        Outgoing::UpdateAvailable {
            version: "99.0.0".into()
        }
    );
    b.disconnect().await;
}

/// The background service: a download goes on after the browser closes, and
/// a browser that connects again hears how it went. Over the real pipe.
#[tokio::test(flavor = "multi_thread")]
async fn the_service_outlives_the_browser() {
    let srv = TestServer::start(Behavior {
        require_cookie: Some("session=1".into()),
        ..Behavior::sized(4 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let world = World::new();
    let lib = world.library();
    let env = HostEnv {
        service: true,
        ..world.env()
    };
    let hub = rdm_host::Hub::new(cfg(dir.path()), env, rdm_core::Downloader::new).unwrap();
    let _claim = lib.claim_service().unwrap().unwrap();
    let mut listener = rdm_host::relay::Listener::bind(&lib).unwrap();
    let accepting = hub.clone();
    let server = tokio::spawn(async move {
        loop {
            let c = listener.accept().await.unwrap();
            tokio::spawn(rdm_host::relay::serve_client(accepting.clone(), c));
        }
    });

    // One browser: starts the download, sees it move, and closes.
    let (mut browser, host) = tokio::io::duplex(64 << 10);
    let (hr, hw) = tokio::io::split(host);
    let service = rdm_host::relay::connect(&lib, None).await.unwrap();
    let relay = tokio::spawn(rdm_host::relay::relay(hr, hw, service));
    let send = |v: Value| serde_json::to_vec(&v).unwrap();
    write_frame(
        &mut browser,
        &send(json!({"type": "download", "id": "a", "url": srv.file_url(),
                     "cookies": "session=1", "rateLimit": 2 << 20})),
    )
    .await
    .unwrap();
    loop {
        let f = read_frame(&mut browser).await.unwrap().unwrap();
        match serde_json::from_slice(&f).unwrap() {
            Outgoing::Progress { downloaded, .. } if downloaded > 0 => break,
            Outgoing::Failed { error, .. } => panic!("{error}"),
            _ => {}
        }
    }
    drop(browser);
    let _ = tokio::time::timeout(Duration::from_secs(5), relay)
        .await
        .expect("the relay ends with the browser");
    assert!(hub.busy(), "the download stopped with the browser");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while hub.busy() {
        assert!(tokio::time::Instant::now() < deadline, "didn't finish");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // The next one hears that it finished.
    let mut c = rdm_host::relay::connect(&lib, None).await.unwrap();
    write_frame(&mut c, &send(json!({"type": "ping"}))).await.unwrap();
    let mut last = None;
    for _ in 0..2 {
        let f = tokio::time::timeout(Duration::from_secs(5), read_frame(&mut c))
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        last = Some(serde_json::from_slice::<Outgoing>(&f).unwrap());
    }
    let Some(Outgoing::Finished { path, bytes, .. }) = last else {
        panic!("{last:?}")
    };
    assert_eq!(bytes, 4 << 20);
    assert_eq!(
        hex::encode(Sha256::digest(std::fs::read(path).unwrap())),
        srv.sha256()
    );
    // The cookie was never written down.
    for f in std::fs::read_dir(lib.dir()).unwrap().flatten() {
        let text = std::fs::read(f.path()).unwrap_or_default();
        assert!(
            !String::from_utf8_lossy(&text).contains("session=1"),
            "{:?}",
            f.path()
        );
    }
    server.abort();
}
