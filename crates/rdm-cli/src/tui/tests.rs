use super::*;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn screen(app: &mut App, w: u16, h: u16) -> String {
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
    t.draw(|f| view::render(app, f)).unwrap();
    let buf = t.backend().buffer();
    (0..h)
        .map(|y| {
            (0..w)
                .map(|x| buf[(x, y)].symbol().to_owned())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Types a line into the prompt and presses Enter.
fn send(app: &mut App, line: &str) {
    app.on_term(Term::Paste(line.into()));
    // Enter on an open menu would pick from it; a typed command with
    // arguments has no menu, and a bare command runs either way.
    app.on_key(key(KeyCode::Enter));
}

struct Setup {
    _home: tempfile::TempDir,
    app: App,
    rx: mpsc::UnboundedReceiver<Msg>,
    dir: PathBuf,
}

fn setup(extra: &[&str]) -> Setup {
    use clap::Parser;
    let home = tempfile::tempdir().unwrap();
    let lib = Library::at(home.path().join("home")).unwrap();
    let dir = home.path().join("dl");
    let mut argv = vec!["rdm", "-o", dir.to_str().unwrap()];
    argv.extend_from_slice(extra);
    let args = Args::parse_from(argv);
    let dl = Downloader::new(engine_config(&args).unwrap()).unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let app = App::new(lib, dl, tx, &args);
    Setup {
        _home: home,
        app,
        rx,
        dir,
    }
}

/// A list holding one download of each kind.
fn with_samples(s: &mut Setup) {
    let dir = s.dir.clone();
    s.app
        .lib
        .update(|l| {
            for (name, status, total) in [
                ("Resident.Evil.2-SteamRIP.com.rar", Status::Paused, 25_346_328_122),
                ("big.iso", Status::LinkExpired, 4 << 30),
                ("notes.pdf", Status::Done, 1 << 20),
            ] {
                let id = l.add(
                    format!("https://host/d/{name}?token=secret"),
                    dir.clone(),
                    Some(name.into()),
                    Options::default(),
                );
                let e = l.get_mut(id).unwrap();
                e.status = status;
                e.total = Some(total);
            }
        })
        .unwrap();
    s.app.reload();
}

#[tokio::test]
async fn first_screen_welcomes_and_shows_the_prompt() {
    let mut s = setup(&[]);
    let out = screen(&mut s.app, 100, 24);
    println!("{out}");
    for want in [
        "Welcome to rdm",
        "Paste a link",
        "Type / for commands",
        "? for shortcuts",
        "4 conn",
    ] {
        assert!(out.contains(want), "missing {want:?}:\n{out}");
    }
}

#[tokio::test]
async fn panel_lists_unfinished_downloads_without_tokens() {
    let mut s = setup(&[]);
    with_samples(&mut s);
    let out = screen(&mut s.app, 120, 24);
    println!("{out}");
    for want in ["Downloads", "#1", "Resident.Evil", "paused", "#2", "link expired"] {
        assert!(out.contains(want), "missing {want:?}:\n{out}");
    }
    // Finished downloads leave the panel; /list still has them.
    assert!(!out.contains("notes.pdf"), "{out}");
    send(&mut s.app, "/list");
    let out = screen(&mut s.app, 120, 30);
    println!("{out}");
    assert!(
        out.contains("notes.pdf") && out.contains("3 download(s)"),
        "{out}"
    );
    assert!(!out.contains("secret"), "a token leaked onto the screen:\n{out}");
}

#[tokio::test]
async fn typing_a_slash_opens_the_menu() {
    let mut s = setup(&[]);
    s.app.on_key(key(KeyCode::Char('/')));
    s.app.on_key(key(KeyCode::Char('p')));
    let out = screen(&mut s.app, 100, 24);
    println!("{out}");
    assert!(out.contains("/pause") && out.contains("/prune"), "{out}");
    assert!(!out.contains("/resume"), "{out}");
    s.app.on_key(key(KeyCode::Down));
    s.app.on_key(key(KeyCode::Tab));
    assert_eq!(s.app.composer.text(), "/prune ");
}

#[tokio::test]
async fn unknown_input_is_explained() {
    let mut s = setup(&[]);
    send(&mut s.app, "hello there");
    let out = screen(&mut s.app, 100, 24);
    assert!(out.contains("> hello there"), "{out}");
    assert!(out.contains("Paste a link that starts with http"), "{out}");
    send(&mut s.app, "/frobnicate");
    assert!(screen(&mut s.app, 100, 24).contains("Unknown command /frobnicate"));
}

#[tokio::test]
async fn delete_asks_first() {
    let mut s = setup(&[]);
    with_samples(&mut s);
    send(&mut s.app, "/delete 2");
    let out = screen(&mut s.app, 120, 24);
    assert!(out.contains("Delete #2 big.iso and its partial file?"), "{out}");
    s.app.on_key(key(KeyCode::Char('n')));
    assert!(s.app.item(2).is_some());
    send(&mut s.app, "/delete 2");
    s.app.on_key(key(KeyCode::Char('y')));
    assert!(s.app.item(2).is_none());
    assert!(screen(&mut s.app, 120, 24).contains("Deleted #2 big.iso"));
}

#[tokio::test]
async fn settings_are_remembered() {
    let mut s = setup(&[]);
    let other = s.dir.join("games");
    send(&mut s.app, &format!("/dir {}", other.display()));
    send(&mut s.app, "/limit 2M");
    send(&mut s.app, "/connections 8");
    let prefs = s.app.lib.prefs();
    assert_eq!(prefs.dir.as_deref(), Some(other.as_path()));
    assert_eq!(prefs.limit, Some(2 << 20));
    assert_eq!(prefs.connections, Some(8));
    assert!(screen(&mut s.app, 100, 24).contains("limit 2.0 MiB/s"));
    send(&mut s.app, "/limit off");
    assert_eq!(s.app.lib.prefs().limit, None);
    send(&mut s.app, "/connections 999");
    assert!(screen(&mut s.app, 100, 24).contains("from 1 to 64"));
}

#[tokio::test]
async fn ctrl_c_clears_then_asks_before_quitting() {
    let mut s = setup(&[]);
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    s.app.on_term(Term::Paste("/li".into()));
    s.app.on_key(ctrl_c);
    assert!(s.app.composer.is_empty());
    assert!(s.app.quitting.is_none());
    s.app.on_key(ctrl_c);
    assert!(s.app.quitting.is_none());
    assert!(screen(&mut s.app, 100, 24).contains("Press Ctrl-C again"));
    s.app.on_key(ctrl_c);
    assert!(s.app.quitting.is_some());
}

#[tokio::test]
async fn downloads_sent_from_the_browser_appear_live() {
    let mut s = setup(&[]);
    // The browser host records a download while the manager is open.
    let tracker = crate::library::Tracker::begin_from(
        &s.app.lib,
        Source::Browser,
        "https://site.example/d/game.rar?token=secret",
        &s.dir,
        None,
        Options::default(),
    )
    .unwrap();
    tracker.started("game.rar", Some(4 << 30)).unwrap();
    s.app.reload();
    let out = screen(&mut s.app, 120, 30);
    println!("{out}");
    assert!(out.contains("From the browser: game.rar"), "{out}");
    assert!(out.contains("in browser"), "{out}");
    assert!(!out.contains("secret"), "{out}");

    // It runs in the browser host, so the manager says where to pause it.
    send(&mut s.app, "/pause 1");
    assert!(screen(&mut s.app, 120, 30).contains("running in the browser"));

    // Announced once, not on every reload.
    s.app.reload();
    let out = screen(&mut s.app, 120, 40);
    assert_eq!(out.matches("From the browser").count(), 1, "{out}");

    // When the browser pauses it, it can be resumed from here.
    tracker.finish(&Err(Error::Paused));
    s.app.reload();
    assert_eq!(s.app.item(1).unwrap().status, Status::Paused);
}

#[tokio::test]
async fn only_one_manager_window_is_marked_open() {
    let s = setup(&[]);
    assert!(s.app.lib.tui_open());
    assert!(s.app.lib.claim_tui().unwrap().is_none());
}

#[tokio::test]
async fn interrupted_downloads_show_as_paused() {
    let mut s = setup(&[]);
    with_samples(&mut s);
    // A download left "downloading" by a PC that shut down.
    s.app
        .lib
        .update(|l| l.downloads[0].status = Status::Downloading)
        .unwrap();
    s.app.reload();
    let row = s.app.item(1).unwrap();
    assert_eq!(row.status, Status::Paused);
    assert!(!row.elsewhere);
}

/// Feeds the app its own messages until `done` says stop.
async fn pump(s: &mut Setup, mut done: impl FnMut(&mut App, &Msg) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while let Ok(Some(msg)) = tokio::time::timeout_at(deadline.into(), s.rx.recv()).await {
        let stop = done(&mut s.app, &msg);
        s.app.on_msg(msg);
        if stop {
            return;
        }
    }
    panic!("timed out");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn download_pause_expire_and_continue_with_a_new_link() {
    use rdm_testserver::{Behavior, TestServer};
    let srv = TestServer::start(Behavior {
        token: Some("a".into()),
        throttle: Some(2 << 20),
        ..Behavior::sized(8 << 20)
    })
    .await;
    let mut s = setup(&["--allow-private"]);

    // Paste a link and press Enter.
    send(&mut s.app, &format!("{}?token=a", srv.file_url()));
    assert_eq!(s.app.running.len(), 1);
    let id = *s.app.running.keys().next().unwrap();

    // Once 2 MiB are in, /pause (there's only one, so no number needed).
    pump(&mut s, |app, msg| {
        if let Msg::Job(_, Event::Progress(p)) = msg
            && p.downloaded >= 2 << 20
            && !app.running.values().any(|r| r.pausing)
        {
            send(app, "/pause");
        }
        matches!(msg, Msg::Done(..))
    })
    .await;
    let saved = s.app.item(id).unwrap().bytes.unwrap();
    assert!((2 << 20..8 << 20).contains(&saved), "{saved}");
    let out = screen(&mut s.app, 120, 30);
    println!("{out}");
    assert!(out.contains(&format!("#{id} Paused file")), "{out}");

    // The link expires. /resume fails and says what to do.
    srv.update(|b| {
        b.token = Some("b".into());
        b.throttle = None;
    });
    send(&mut s.app, "/resume");
    pump(&mut s, |_, msg| matches!(msg, Msg::Done(..))).await;
    assert_eq!(s.app.item(id).unwrap().status, Status::LinkExpired);
    let out = screen(&mut s.app, 120, 30);
    println!("{out}");
    assert!(out.contains(&format!("/link {id} <new link>")), "{out}");

    // /link with the fresh link continues from where it stopped.
    send(&mut s.app, &format!("/link {}?token=b", srv.file_url()));
    let mut resumed = None;
    pump(&mut s, |_, msg| {
        if let Msg::Job(_, Event::Started { resumed_from, .. }) = msg {
            resumed = Some(*resumed_from);
        }
        matches!(msg, Msg::Done(..))
    })
    .await;
    assert_eq!(resumed, Some(saved));
    assert_eq!(s.app.item(id).unwrap().status, Status::Done);
    let out = screen(&mut s.app, 120, 40);
    println!("{out}");
    assert!(out.contains(&format!("#{id} Finished file")), "{out}");
    let got = std::fs::read(s.dir.join("file")).unwrap();
    use sha2::Digest;
    assert_eq!(hex::encode(sha2::Sha256::digest(&got)), srv.sha256());
}
