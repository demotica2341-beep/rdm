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
                ("debian-13.1.0-amd64-DVD-1.iso", Status::Paused, 25_346_328_122),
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
async fn the_welcome_box_fits_narrow_windows() {
    let mut s = setup(&[]);
    for width in [120u16, 60, 48, 47, 40, 30] {
        let out = screen(&mut s.app, width, 24);
        assert!(out.contains("Welcome to rdm"), "width {width}:\n{out}");
        // Every border line is whole: a wrapped box would leave a row that
        // starts with the tail of its top or bottom edge.
        let broken = out
            .lines()
            .any(|l| l.starts_with('─') || l.trim() == "│" || l.trim() == "╮" || l.trim() == "╯");
        assert!(!broken, "the box wrapped at width {width}:\n{out}");
        // The first line tells which form it is. (The prompt at the bottom
        // has rounded corners of its own, so look only there.)
        let first = out.lines().next().unwrap_or_default();
        if width >= 48 {
            assert!(
                first.starts_with('╭') && first.ends_with('╮'),
                "width {width}:\n{out}"
            );
        } else {
            assert!(first.starts_with('✻'), "width {width}:\n{out}");
        }
    }
    // The folder shown follows /dir, and /clear keeps the box.
    let other = s.dir.join("games");
    send(&mut s.app, &format!("/dir {}", other.display()));
    assert!(screen(&mut s.app, 160, 24).contains("games"));
    send(&mut s.app, "/list");
    assert!(screen(&mut s.app, 160, 40).contains("No downloads yet"));
    send(&mut s.app, "/clear");
    let out = screen(&mut s.app, 120, 24);
    assert!(out.contains("Welcome to rdm"), "the logo went away:\n{out}");
    assert!(
        !out.contains("No downloads yet"),
        "the log was not cleared:\n{out}"
    );
    // Ctrl-L does the same.
    send(&mut s.app, "/list");
    s.app
        .on_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL));
    let out = screen(&mut s.app, 120, 24);
    assert!(
        out.contains("Welcome to rdm") && !out.contains("No downloads yet"),
        "{out}"
    );
}

/// The last column of a rendered screen, top to bottom.
fn last_column(out: &str, w: usize) -> String {
    out.lines()
        .map(|l| l.chars().chain(std::iter::repeat(' ')).nth(w - 1).unwrap())
        .collect()
}

/// A wheel turn at a screen position.
fn wheel(app: &mut App, up: bool, column: u16, row: u16) {
    use crossterm::event::{MouseEvent, MouseEventKind};
    app.on_term(Term::Mouse(MouseEvent {
        kind: if up {
            MouseEventKind::ScrollUp
        } else {
            MouseEventKind::ScrollDown
        },
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }));
}

/// The row of the first line containing `text`.
fn row_of(out: &str, text: &str) -> u16 {
    out.lines()
        .position(|l| l.contains(text))
        .expect("text on screen") as u16
}

#[tokio::test]
async fn every_download_can_be_scrolled_to_in_the_panel() {
    let mut s = setup(&[]);
    let dir = s.dir.clone();
    s.app
        .lib
        .update(|l| {
            for i in 1..=14 {
                let id = l.add(
                    format!("https://host/f{i:02}.bin"),
                    dir.clone(),
                    Some(format!("file-{i:02}.bin")),
                    Options::default(),
                );
                l.get_mut(id).unwrap().status = Status::Paused;
            }
        })
        .unwrap();
    s.app.reload();
    let (w, h) = (120u16, 30u16);
    let out = screen(&mut s.app, w, h);
    println!("{out}");
    assert!(out.contains("1–6 of 14"), "{out}");
    assert!(
        out.contains("file-01.bin") && out.contains("file-06.bin") && !out.contains("file-07.bin"),
        "{out}"
    );
    // A scrollbar in the panel's last column.
    let col = last_column(&out, w as usize);
    assert!(col.contains('█') && col.contains('│'), "no scrollbar:\n{col}");

    // Ctrl-↓ scrolls one row.
    s.app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::CONTROL));
    let out = screen(&mut s.app, w, h);
    assert!(
        out.contains("2–7 of 14") && out.contains("file-07.bin") && !out.contains("file-01.bin"),
        "{out}"
    );

    // The wheel over the panel scrolls it, and stops at the end.
    let row = row_of(&out, "file-07.bin");
    for _ in 0..20 {
        wheel(&mut s.app, false, 10, row);
    }
    let out = screen(&mut s.app, w, h);
    assert!(out.contains("9–14 of 14") && out.contains("file-14.bin"), "{out}");
    // And back to the top.
    for _ in 0..20 {
        wheel(&mut s.app, true, 10, row);
    }
    assert!(screen(&mut s.app, w, h).contains("1–6 of 14"));
    // Plain ↑ still walks the prompt history, not the panel.
    s.app.on_key(key(KeyCode::Down));
    assert!(screen(&mut s.app, w, h).contains("1–6 of 14"));
}

#[tokio::test]
async fn the_log_has_a_scrollbar_and_the_wheel_scrolls_it() {
    let mut s = setup(&[]);
    for _ in 0..3 {
        send(&mut s.app, "/help");
    }
    let (w, h) = (100u16, 24u16);
    let out = screen(&mut s.app, w, h);
    let col = last_column(&out, w as usize);
    assert!(col.contains('█'), "no scrollbar on a long log:\n{out}");
    // At the bottom: the newest help is on screen, the logo is not.
    assert!(!out.contains("Welcome to rdm"), "{out}");
    // The wheel over the log scrolls back to the top, where the logo is.
    for _ in 0..200 {
        wheel(&mut s.app, true, 5, 5);
    }
    let out = screen(&mut s.app, w, h);
    assert!(out.contains("Welcome to rdm"), "{out}");
    assert!(out.contains("scrolled up"), "{out}");
    // A short log has no scrollbar.
    let mut fresh = setup(&[]);
    let out = screen(&mut fresh.app, w, h);
    assert!(!last_column(&out, w as usize).contains('█'), "{out}");
}

#[tokio::test]
async fn the_command_menu_scrolls_to_every_command() {
    let mut s = setup(&[]);
    s.app.on_key(key(KeyCode::Char('/')));
    let (w, h) = (110u16, 30u16);
    let out = screen(&mut s.app, w, h);
    println!("{out}");
    let total = super::command::COMMANDS.len();
    assert!(total > 8);
    assert!(out.contains(&format!("1/{total}")), "{out}");
    assert!(out.contains("/get") && !out.contains("/quit"), "{out}");
    // The wheel over the menu moves through it to the last command.
    let row = row_of(&out, "/get");
    for _ in 0..total - 1 {
        wheel(&mut s.app, false, 10, row);
    }
    let out = screen(&mut s.app, w, h);
    assert!(
        out.contains(&format!("{total}/{total}")) && out.contains("/quit"),
        "{out}"
    );
    assert_eq!(s.app.composer.menu_selected().unwrap().name, "/quit");
}

#[tokio::test]
async fn panel_lists_unfinished_downloads_without_tokens() {
    let mut s = setup(&[]);
    with_samples(&mut s);
    let out = screen(&mut s.app, 120, 24);
    println!("{out}");
    for want in ["Downloads", "#1", "debian-13", "paused", "#2", "link expired"] {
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

    // It runs in the browser host, so the manager asks the host to pause it.
    send(&mut s.app, "/pause 1");
    assert!(screen(&mut s.app, 120, 30).contains("Asked the browser to pause game.rar"));
    assert_eq!(s.app.lib.take_controls(|_| true), vec![Control::Pause { id: 1 }]);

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

// ---- queue, speed, browser control, clipboard, updates --------------------

fn slow_server() -> rdm_testserver::Behavior {
    rdm_testserver::Behavior {
        throttle: Some(256 << 10),
        ..rdm_testserver::Behavior::sized(8 << 20)
    }
}

/// Pumps until download `id` reports being done (paused, finished, failed).
async fn until_done(s: &mut Setup, id: u64) {
    pump(s, |_, msg| matches!(msg, Msg::Done(d, _) if *d == id)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_so_many_run_at_once_and_the_rest_wait_their_turn() {
    let srv = rdm_testserver::TestServer::start(slow_server()).await;
    let mut s = setup(&["--allow-private"]);
    send(&mut s.app, "/max 1");
    send(&mut s.app, &srv.url("/file/a.bin"));
    send(&mut s.app, &srv.url("/file/b.bin"));
    assert_eq!(s.app.running.len(), 1);
    assert!(s.app.running.contains_key(&1));
    assert!(s.app.is_queued(2));
    let out = screen(&mut s.app, 120, 30);
    assert!(
        out.contains("waiting for a free slot") && out.contains("queued"),
        "{out}"
    );

    // The first one stops: the second starts by itself.
    pump(&mut s, |app, msg| {
        if let Msg::Job(1, Event::Progress(p)) = msg
            && p.downloaded > 0
            && !app.running.values().any(|r| r.pausing)
        {
            send(app, "/pause 1");
        }
        matches!(msg, Msg::Done(1, _))
    })
    .await;
    assert!(
        s.app.running.contains_key(&2),
        "the queued download did not start"
    );
    assert!(!s.app.is_queued(2));

    // Pausing a queued download just takes it out of the queue.
    send(&mut s.app, "/resume 1");
    assert!(s.app.is_queued(1));
    send(&mut s.app, "/pause 1");
    assert!(!s.app.is_queued(1));
    assert!(screen(&mut s.app, 120, 40).contains("taken out of the queue"));

    // No limit: everything runs.
    send(&mut s.app, "/max off");
    send(&mut s.app, "/resume 1");
    assert_eq!(s.app.running.len(), 2);
    assert_eq!(s.app.lib.prefs().max_active, Some(0));
    send(&mut s.app, "/pause all");
    until_done(&mut s, 1).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_speed_of_a_running_download_can_be_changed() {
    let srv = rdm_testserver::TestServer::start(rdm_testserver::Behavior::sized(8 << 20)).await;
    let mut s = setup(&["--allow-private", "--limit", "256K"]);
    send(&mut s.app, &srv.file_url());
    let mut starts = Vec::new();
    let mut changed = false;
    pump(&mut s, |app, msg| {
        match msg {
            Msg::Job(1, Event::Started { resumed_from, .. }) => starts.push(*resumed_from),
            Msg::Job(1, Event::Progress(p)) if p.downloaded > 0 && !changed => {
                changed = true;
                // Lift the limit while it runs.
                send(app, "/limit 1 off");
            }
            _ => {}
        }
        matches!(msg, Msg::Done(1, Ok(_)))
    })
    .await;
    // The same job carried on and finished unlimited: it was not paused
    // and started again. (8 MiB at 256 KiB/s would time this test out.)
    assert_eq!(starts, vec![0]);
    assert_eq!(s.app.item(1).unwrap().status, Status::Done);
    assert_eq!(s.app.lib.load().unwrap().downloads[0].options.limit, None);
    let out = screen(&mut s.app, 120, 40);
    assert!(out.contains("#1 file: full speed"), "{out}");
    assert!(
        !out.contains("Paused file"),
        "a speed change must not report a pause:\n{out}"
    );
    send(&mut s.app, "/limit 1 fast");
    assert!(screen(&mut s.app, 120, 40).contains("invalid rate"));
}

#[tokio::test]
async fn browser_downloads_are_controlled_through_the_host() {
    let mut s = setup(&[]);
    let tracker = crate::library::Tracker::begin_from(
        &s.app.lib,
        Source::Browser,
        "https://site.example/d/game.rar",
        &s.dir,
        None,
        Options::default(),
    )
    .unwrap();
    tracker.started("game.rar", Some(4 << 30)).unwrap();
    s.app.reload();
    let take = |app: &App| app.lib.take_controls(|_| true);

    send(&mut s.app, "/pause 1");
    assert_eq!(take(&s.app), vec![Control::Pause { id: 1 }]);
    assert!(screen(&mut s.app, 120, 30).contains("Asked the browser to pause game.rar"));

    send(&mut s.app, "/limit 1 2M");
    assert_eq!(
        take(&s.app),
        vec![Control::SetLimit {
            id: 1,
            limit: Some(2 << 20)
        }]
    );

    send(&mut s.app, "/delete 1");
    s.app.on_key(key(KeyCode::Char('y')));
    assert_eq!(take(&s.app), vec![Control::Cancel { id: 1 }]);
    // The host does the deleting; this window leaves the entry alone.
    assert!(s.app.item(1).is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resuming_a_browser_download_goes_to_the_browser_first() {
    let srv = rdm_testserver::TestServer::start(slow_server()).await;
    let mut s = setup(&["--allow-private"]);
    let begin = |lib: &Library, url: String, dir: &Path, name: &str| {
        let t =
            crate::library::Tracker::begin_from(lib, Source::Browser, &url, dir, None, Options::default())
                .unwrap();
        t.started(name, Some(8 << 20)).unwrap();
        t.finish(&Err(Error::Paused));
    };
    begin(&s.app.lib, srv.url("/file/a.bin"), &s.dir, "a.bin");
    begin(&s.app.lib, srv.url("/file/b.bin"), &s.dir, "b.bin");
    s.app.reload();

    // #1: the browser host is there and takes the request.
    send(&mut s.app, "/resume 1");
    assert!(
        s.app.running.is_empty(),
        "started here instead of asking the browser"
    );
    assert_eq!(
        s.app.lib.take_controls(|id| id == 1),
        vec![Control::Resume { id: 1 }]
    );
    let host = crate::library::Tracker::resume(&s.app.lib, 1, None, Options::default()).unwrap();
    s.app.check_handoffs();
    assert!(s.app.handoffs.is_empty());
    assert!(s.app.running.is_empty());
    assert!(screen(&mut s.app, 120, 30).contains("#1 a.bin resumed in the browser"));
    drop(host);

    // #2: no browser is open, so nobody takes it and it resumes here.
    send(&mut s.app, "/resume 2");
    assert!(s.app.running.is_empty());
    s.app.check_handoffs();
    assert!(s.app.running.is_empty(), "gave up on the browser at once");
    s.app.handoffs.get_mut(&2).unwrap().until = Instant::now();
    s.app.check_handoffs();
    assert!(s.app.running.contains_key(&2));
    assert!(
        s.app.lib.take_controls(|_| true).is_empty(),
        "the request was left behind"
    );
    send(&mut s.app, "/pause 2");
    until_done(&mut s, 2).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_browser_download_that_needs_the_login_says_so() {
    let srv = rdm_testserver::TestServer::start(rdm_testserver::Behavior {
        require_cookie: Some("session=1".into()),
        ..rdm_testserver::Behavior::sized(1 << 20)
    })
    .await;
    let mut s = setup(&["--allow-private"]);
    let t = crate::library::Tracker::begin_from(
        &s.app.lib,
        Source::Browser,
        &srv.file_url(),
        &s.dir,
        None,
        Options::default(),
    )
    .unwrap();
    t.started("file", Some(1 << 20)).unwrap();
    t.finish(&Err(Error::Paused));
    s.app.reload();
    // No browser answers, so it resumes here, without the browser cookies.
    send(&mut s.app, "/resume 1");
    s.app.handoffs.get_mut(&1).unwrap().until = Instant::now();
    s.app.check_handoffs();
    until_done(&mut s, 1).await;
    let out = screen(&mut s.app, 120, 40);
    assert!(
        out.contains("came from the browser and may need your login"),
        "{out}"
    );
    assert!(
        out.contains("Resume it from the rdm button in the browser"),
        "{out}"
    );
}

#[tokio::test]
async fn a_copied_link_is_offered_and_tab_takes_it() {
    let mut s = setup(&[]);
    let link = "https://site.example/d/new.iso?token=secret";
    s.app.on_msg(Msg::Clipboard(link.into()));
    let out = screen(&mut s.app, 120, 24);
    assert!(
        out.contains("Tab to download the link you copied: https://site.example/d/new.iso"),
        "{out}"
    );
    assert!(!out.contains("secret"), "{out}");
    s.app.on_key(key(KeyCode::Tab));
    assert_eq!(s.app.composer.text(), link);
    assert!(s.app.offer.is_none());
    // Nothing downloads until Enter; and the same link is offered once.
    assert!(s.app.items.is_empty());
    s.app.on_key(key(KeyCode::Esc));
    s.app.on_msg(Msg::Clipboard(link.into()));
    assert!(s.app.offer.is_none());

    // Esc dismisses an offer.
    s.app.on_msg(Msg::Clipboard("https://site.example/other".into()));
    s.app.on_key(key(KeyCode::Esc));
    assert!(s.app.offer.is_none());

    // With one download waiting for a new link, the offer is to continue it.
    with_samples(&mut s);
    s.app.on_msg(Msg::Clipboard("https://site.example/fresh".into()));
    assert!(screen(&mut s.app, 120, 24).contains("Tab to continue #2 with the link you copied"));
    s.app.on_key(key(KeyCode::Tab));
    assert_eq!(s.app.composer.text(), "/link 2 https://site.example/fresh");
    s.app.on_key(key(KeyCode::Esc));

    // A link that is already in the list is not offered.
    s.app
        .on_msg(Msg::Clipboard("https://host/d/big.iso?token=secret".into()));
    assert!(s.app.offer.is_none());

    // Off means off, and it is remembered.
    send(&mut s.app, "/clipboard off");
    s.app
        .on_msg(Msg::Clipboard("https://site.example/another".into()));
    assert!(s.app.offer.is_none());
    assert_eq!(s.app.lib.prefs().clipboard, Some(false));
    assert!(!s.app.clip_on.load(Ordering::Relaxed));
}

#[tokio::test]
async fn a_newer_version_is_announced_and_failures_stay_quiet() {
    use rdm_library::update::{Installed, Outcome};
    let mut s = setup(&[]);
    // An automatic look that fails, or finds nothing, says nothing.
    s.app
        .on_msg(Msg::Update(App::update_answer(false, Err("offline".into()))));
    s.app
        .on_msg(Msg::Update(App::update_answer(false, Ok(Outcome::UpToDate))));
    let out = screen(&mut s.app, 120, 30);
    assert!(
        !out.contains("offline") && !out.contains("latest version"),
        "{out}"
    );

    // Found but not installed: says how to install it.
    let available = Outcome::Available {
        version: "9.9.9".into(),
        from_source: false,
    };
    s.app
        .on_msg(Msg::Update(App::update_answer(false, Ok(available))));
    let out = screen(&mut s.app, 120, 30);
    assert!(
        out.contains("rdm 9.9.9 is available") && out.contains("/update auto on"),
        "{out}"
    );

    // Installed: says so, and that the extension follows.
    let installed = Outcome::Installed {
        version: "9.9.9".into(),
        installed: Installed {
            programs: vec![],
            extensions: vec!["ext".into()],
        },
    };
    s.app
        .on_msg(Msg::Update(App::update_answer(false, Ok(installed))));
    let out = screen(&mut s.app, 120, 30);
    assert!(
        out.contains("rdm 9.9.9 installed")
            && out.contains("Restart rdm")
            && out.contains("extension reloads"),
        "{out}"
    );

    // Asked for: it answers either way.
    s.app
        .on_msg(Msg::Update(App::update_answer(true, Ok(Outcome::UpToDate))));
    s.app
        .on_msg(Msg::Update(App::update_answer(true, Err("offline".into()))));
    let out = screen(&mut s.app, 120, 40);
    assert!(
        out.contains("is the latest version") && out.contains("Couldn't update rdm: offline"),
        "{out}"
    );
}

#[tokio::test]
async fn automatic_updates_are_off_until_turned_on() {
    let mut s = setup(&[]);
    send(&mut s.app, "/update auto");
    assert!(screen(&mut s.app, 120, 30).contains("waits for /update"));
    send(&mut s.app, "/update auto on");
    assert!(screen(&mut s.app, 120, 30).contains("installs updates by itself"));
    assert_eq!(s.app.lib.prefs().auto_update, Some(true));
    // With it on, a failed automatic install is reported.
    s.app
        .on_msg(Msg::Update(App::update_answer(false, Err("disk full".into()))));
    assert!(screen(&mut s.app, 120, 30).contains("Couldn't install a newer rdm: disk full"));
    send(&mut s.app, "/update auto off");
    assert_eq!(s.app.lib.prefs().auto_update, Some(false));
}

// ---- saved queue, many links, sites, schedule, service --------------------

/// Another manager on the same list, as after closing and opening rdm.
fn reopen(s: &mut Setup) {
    let args = <Args as clap::Parser>::parse_from(["rdm", "-o", s.dir.to_str().unwrap(), "--allow-private"]);
    let dl = Downloader::new(engine_config(&args).unwrap()).unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let lib = Library::at(s.app.lib.dir().to_owned()).unwrap();
    s.app._open = None; // the old window is gone
    s.app = App::new(lib, dl, tx, &args);
    s.rx = rx;
}

async fn drain(s: &mut Setup, until: impl Fn(&App) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !until(&s.app) {
        assert!(
            Instant::now() < end,
            "timed out:\n{}",
            screen(&mut s.app, 120, 40)
        );
        if let Ok(Some(m)) = tokio::time::timeout(Duration::from_millis(50), s.rx.recv()).await {
            s.app.on_msg(m);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_mid_queue_and_reopening_goes_on() {
    let srv = rdm_testserver::TestServer::start(slow_server()).await;
    let mut s = setup(&["--allow-private"]);
    send(&mut s.app, "/max 1");
    for n in ["a", "b", "c"] {
        send(&mut s.app, &srv.url(&format!("/file/{n}.bin")));
    }
    assert_eq!(s.app.waiting(), [2, 3]);
    send(&mut s.app, "/move 3 top");
    assert_eq!(s.app.waiting(), [3, 2]);
    assert!(screen(&mut s.app, 120, 40).contains("is number 1 of 2 waiting"));
    send(&mut s.app, "/move 1 top");
    assert!(screen(&mut s.app, 120, 40).contains("isn't waiting in the queue"));

    s.app.quit();
    drain(&mut s, |a| a.running.is_empty()).await;
    assert_eq!(s.app.lib.load().unwrap().queued(), [1, 3, 2]);

    reopen(&mut s);
    assert!(s.app.running.is_empty());
    s.app.resume_queue();
    assert!(
        s.app.running.contains_key(&1),
        "the one that was running goes first"
    );
    assert_eq!(s.app.waiting(), [3, 2]);
    assert!(screen(&mut s.app, 120, 40).contains("Going on with 3 download(s)"));

    // Paused by the user, nothing goes on at the next start.
    send(&mut s.app, "/pause all");
    drain(&mut s, |a| a.running.is_empty()).await;
    assert!(s.app.lib.load().unwrap().queued().is_empty());
    reopen(&mut s);
    s.app.resume_queue();
    assert!(s.app.running.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn several_pasted_links_are_offered_together() {
    let srv = rdm_testserver::TestServer::start(rdm_testserver::Behavior::sized(64 << 10)).await;
    let mut s = setup(&["--allow-private"]);
    let text = format!("{}\r\n\r\n{}\n", srv.url("/file/a.bin"), srv.url("/file/b.bin"));
    s.app.on_term(Term::Paste(text.clone()));
    assert!(screen(&mut s.app, 120, 30).contains("Download these 2 links?"));
    s.app.on_key(key(KeyCode::Char('n')));
    assert!(s.app.items.is_empty());
    s.app.on_term(Term::Paste(text));
    s.app.on_key(key(KeyCode::Char('y')));
    assert_eq!(s.app.items.len(), 2);
    drain(&mut s, |a| a.items.iter().all(|i| i.status == Status::Done)).await;
    // On one line, separated by spaces.
    send(&mut s.app, "https://h.invalid/x https://h.invalid/y");
    assert_eq!(s.app.items.len(), 4);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn site_settings_apply_to_new_downloads() {
    let srv = rdm_testserver::TestServer::start(slow_server()).await;
    let mut s = setup(&["--allow-private"]);
    let to = s.dir.join("site");
    send(&mut s.app, "/site 127.0.0.1 limit 1M");
    send(&mut s.app, "/site 127.0.0.1 connections 2");
    send(&mut s.app, &format!("/site 127.0.0.1 dir {}", to.display()));
    assert!(screen(&mut s.app, 160, 40).contains("at most 2 connections, 1.0 MiB/s each"));
    send(&mut s.app, &srv.file_url());
    let e = &s.app.item(1).unwrap().entry;
    assert_eq!((e.options.limit, &e.dir), (Some(1 << 20), &to));
    send(&mut s.app, "/pause 1");
    until_done(&mut s, 1).await;
    send(&mut s.app, "/site 127.0.0.1 off");
    assert!(s.app.lib.sites().0.is_empty());
    send(&mut s.app, "/site 127.0.0.1 speed fast");
    assert!(screen(&mut s.app, 120, 40).contains("invalid rate"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_schedule_pauses_and_goes_on() {
    use crate::library::schedule::{Action, Rule};
    let srv = rdm_testserver::TestServer::start(slow_server()).await;
    let mut s = setup(&["--allow-private"]);
    send(&mut s.app, &srv.file_url());
    assert!(s.app.running.contains_key(&1));
    let all_day = Rule {
        action: Action::Pause,
        from: 0,
        to: 24 * 60,
        days: 0x7f,
    };
    s.app.set_schedule(queue::ScheduleChange::Add(all_day)).unwrap();
    drain(&mut s, |a| a.running.is_empty()).await;
    assert_eq!(s.app.waiting(), [1]);
    // New ones wait as well.
    send(&mut s.app, &srv.url("/file/b.bin"));
    assert_eq!(s.app.waiting(), [1, 2]);
    let out = screen(&mut s.app, 140, 40);
    assert!(out.contains("waiting for the schedule"), "{out}");
    assert!(out.contains("1. pause 00:00-24:00 every day"), "{out}");
    send(&mut s.app, "/schedule off");
    assert_eq!(s.app.running.len(), 2);
    send(&mut s.app, "/pause all");
    drain(&mut s, |a| a.running.is_empty()).await;
}

/// With the service running, this window only queues and asks.
#[tokio::test]
async fn with_the_service_the_window_leaves_the_work_to_it() {
    let mut s = setup(&[]);
    let service = Library::at(s.app.lib.dir().to_owned()).unwrap().as_service();
    let _claim = service.claim_service().unwrap().unwrap();
    s.app.reload();
    send(&mut s.app, "https://h.invalid/a.bin");
    assert!(s.app.running.is_empty());
    assert_eq!(service.waiting(&service.load().unwrap()), [1]);
    assert!(screen(&mut s.app, 120, 40).contains("service on"));

    // The service takes it and reports progress.
    let t = crate::library::Tracker::resume(&service, 1, None, Options::default()).unwrap();
    t.started("a.bin", Some(1000)).unwrap();
    let live = crate::library::service::Live {
        downloaded: 500,
        speed: 2048.0,
        ..Default::default()
    };
    service.save_live(&[(1, live)].into()).unwrap();
    s.app.reload();
    let out = screen(&mut s.app, 140, 40);
    assert!(
        out.contains("#1 Downloading a.bin") && out.contains("50.0%"),
        "{out}"
    );
    assert!(out.contains("2.0 KiB/s"), "{out}");

    send(&mut s.app, "/limit 1 1M");
    send(&mut s.app, "/link 1 https://h.invalid/new");
    send(&mut s.app, "/pause 1");
    assert_eq!(
        service.take_controls(|id| id == 1),
        [
            Control::SetLimit {
                id: 1,
                limit: Some(1 << 20)
            },
            Control::Relink {
                id: 1,
                url: "https://h.invalid/new".into()
            },
            Control::Pause { id: 1 },
        ]
    );
    t.finish(&Ok(s.dir.join("a.bin")));
    s.app.reload();
    assert!(screen(&mut s.app, 140, 40).contains("#1 Finished a.bin"));

    // Quitting pauses nothing.
    send(&mut s.app, "https://h.invalid/b.bin");
    s.app.quit();
    assert_eq!(service.waiting(&service.load().unwrap()), [2]);
}

#[tokio::test]
async fn settings_other_programs_changed_are_kept() {
    let mut s = setup(&[]);
    let mut p = s.app.lib.prefs();
    p.service = Some(true);
    s.app.lib.save_prefs(&p).unwrap();
    send(&mut s.app, "/notify off");
    send(&mut s.app, "/max 5");
    let p = s.app.lib.prefs();
    assert_eq!(
        (p.service, p.notify, p.max_active),
        (Some(true), Some(false), Some(5))
    );
}
