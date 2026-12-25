//! `rdm` with no URL: an interactive download manager in the style of a
//! coding-agent terminal UI. A scrolling activity log fills the screen, the
//! running downloads sit in a live panel above a prompt, and everything is
//! done by pasting a link or typing a slash command.
//!
//! Downloads come from the saved list (see [`crate::library`]), so the panel
//! also shows downloads started with `rdm <link>` in other windows and ones
//! cut off by closing the terminal or shutting down the PC.

mod actions;
mod clipboard;
mod command;
mod composer;
mod events;
mod exec;
mod log;
mod queue;
mod remote;
mod service;
mod update;
mod view;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use crossterm::event::{self, Event as Term, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::DefaultTerminal;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use rdm_core::{Downloader, Error, Event, JobControl};
use tokio::sync::mpsc;

pub(crate) use self::command::is_web_url;
use self::command::{COMMANDS, Command, Target};
use self::composer::Composer;
pub(crate) use self::queue::DEFAULT_MAX_ACTIVE;
use crate::library::{Busy, Claim, Control, Entry, Library, Options, Prefs, Source, Status, Tracker};
use crate::{Args, engine_config, human};

/// How long quitting waits for running downloads to save their progress.
const QUIT_GRACE: Duration = Duration::from_secs(20);
/// Ctrl-C twice within this time quits.
const QUIT_ARM: Duration = Duration::from_secs(2);
/// Log lines kept; older ones scroll away for good.
const LOG_CAP: usize = 5000;

enum Msg {
    Term(Term),
    Job(u64, Event),
    Done(u64, rdm_core::Result<PathBuf>),
    /// A download link was copied to the clipboard.
    Clipboard(String),
    /// The answer to "is there a newer rdm?".
    Update(update::Check),
    /// The background service was started, or why not.
    Service(Result<(), String>),
}

pub async fn run(args: Args) -> Result<()> {
    let lib = Library::open()?;
    let dl = Downloader::new(engine_config(&args)?).context("could not set up the HTTP client")?;
    let (tx, mut rx) = mpsc::unbounded_channel();

    // Terminal input arrives on a thread of its own, so the async loop only
    // waits on one channel.
    let stop = Arc::new(AtomicBool::new(false));
    let input = {
        let (tx, stop) = (tx.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match event::poll(Duration::from_millis(100)) {
                    Ok(true) => match event::read() {
                        Ok(ev) => {
                            if tx.send(Msg::Term(ev)).is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    },
                    Ok(false) => {}
                    Err(_) => break,
                }
            }
        })
    };

    let mut app = App::new(lib, dl, tx, &args);
    clipboard::watch(app.tx.clone(), stop.clone(), app.clip_on.clone());
    app.check_for_update(false);
    app.wake_service();
    app.follow_schedule();
    app.resume_queue();
    let mut terminal = ratatui::init();
    // Mouse reports give the wheel to the log, panel and menu. Text can
    // still be selected with Shift held while dragging.
    let _ = crossterm::execute!(
        std::io::stdout(),
        event::EnableBracketedPaste,
        event::EnableMouseCapture
    );
    let result = app.run(&mut terminal, &mut rx).await;
    let _ = crossterm::execute!(
        std::io::stdout(),
        event::DisableMouseCapture,
        event::DisableBracketedPaste
    );
    ratatui::restore();
    stop.store(true, Ordering::Relaxed);
    let _ = input.join();
    result
}

/// A download this window is running.
struct Run {
    control: JobControl,
    tracker: Option<Tracker>,
    downloaded: u64,
    total: Option<u64>,
    speed: f64,
    connections: usize,
    /// The latest retry message, shown in the panel.
    note: Option<String>,
    pausing: bool,
    /// Paused by the schedule or by closing rdm: it keeps its place in the
    /// queue and goes on later.
    for_now: bool,
    /// Start again with this link once the pause completes.
    relink: Option<String>,
    started: Instant,
    /// Bytes already on disk when this run began.
    from: u64,
}

/// One download, as the screen shows it.
struct Item {
    entry: Entry,
    status: Status,
    /// Being run by another rdm window.
    elsewhere: bool,
    bytes: Option<u64>,
    speed: f64,
    /// The latest retry message of a download the service runs.
    note: Option<String>,
}

/// A question waiting for y/n in the prompt.
enum Pending {
    Delete(u64),
    /// Several links pasted together.
    Links(Vec<String>),
}

struct App {
    lib: Library,
    dl: Downloader,
    tx: mpsc::UnboundedSender<Msg>,
    prefs: Prefs,
    /// Folder for new downloads.
    dir: PathBuf,
    connections: usize,
    limit: Option<u32>,
    items: Vec<Item>,
    running: HashMap<u64, Run>,
    /// Saved progress of downloads run elsewhere, for their speeds.
    seen: HashMap<u64, crate::library::SavedRate>,
    log: Vec<Line<'static>>,
    /// Lines scrolled back from the bottom of the log.
    scroll: usize,
    composer: Composer,
    pending: Option<Pending>,
    /// A short hint in the status line.
    hint: Option<(String, Instant)>,
    quit_armed: Option<Instant>,
    quitting: Option<Instant>,
    tick: u64,
    last_reload: Instant,
    /// Marks this window as the open download manager, so the browser
    /// extension doesn't start a second one.
    _open: Option<Claim>,
    /// Downloads already seen, to announce new ones from the browser.
    /// None until the first load, whose downloads are not news.
    seen_ids: Option<std::collections::HashSet<u64>>,
    schedule: Vec<crate::library::schedule::Rule>,
    /// The schedule says not to download now.
    held: bool,
    /// The limit the schedule sets for all downloads together.
    schedule_limit: Option<u32>,
    /// The background service is running.
    service: bool,
    /// It is being started; downloads wait for it.
    service_starting: bool,
    allow_private: bool,
    /// The service's downloads when last looked, to tell what became of
    /// them.
    followed: HashMap<u64, service::Followed>,
    /// Downloads this window runs at once; 0 is no limit.
    max_active: usize,
    /// Browser downloads the host was asked to resume, and until when to
    /// wait for it before resuming here instead.
    handoffs: HashMap<u64, remote::Handoff>,
    /// A link copied to the clipboard, offered in the prompt.
    offer: Option<String>,
    /// Links already offered or downloaded, so each is offered once.
    offered: std::collections::HashSet<String>,
    /// Whether the clipboard thread may read the clipboard (`/clipboard`).
    clip_on: Arc<AtomicBool>,
    /// The welcome box heads the log.
    show_welcome: bool,
    /// The first download the panel shows, when there are more than fit.
    panel_scroll: usize,
    /// Where the log, panel and menu were last drawn, for the mouse wheel.
    areas: Areas,
}

/// Screen areas from the last frame.
#[derive(Debug, Default, Clone, Copy)]
struct Areas {
    log: ratatui::layout::Rect,
    panel: ratatui::layout::Rect,
    menu: Option<ratatui::layout::Rect>,
}

// Styles shared by the log and the view.
const ACCENT: Color = Color::Rgb(215, 119, 87);
const DIM: Color = Color::DarkGray;

fn dim() -> Style {
    Style::new().fg(DIM)
}

impl App {
    fn new(lib: Library, dl: Downloader, tx: mpsc::UnboundedSender<Msg>, args: &Args) -> Self {
        let prefs = lib.prefs();
        // Options given on the command line win over remembered ones.
        let dir = if args.output_dir != Path::new(".") {
            args.output_dir.clone()
        } else {
            prefs.dir.clone().unwrap_or_else(|| args.output_dir.clone())
        };
        let dir = std::path::absolute(&dir).unwrap_or(dir);
        let connections = if args.connections != 4 {
            args.connections
        } else {
            prefs.connections.unwrap_or(args.connections)
        };
        let limit = args.limit.map(std::num::NonZeroU32::get).or(prefs.limit);
        let open = lib.claim_tui().ok().flatten();
        let mut app = Self {
            lib,
            dl,
            tx,
            prefs,
            dir,
            connections,
            limit,
            items: Vec::new(),
            running: HashMap::new(),
            seen: HashMap::new(),
            log: Vec::new(),
            scroll: 0,
            composer: Composer::default(),
            pending: None,
            hint: None,
            quit_armed: None,
            quitting: None,
            tick: 0,
            last_reload: Instant::now() - Duration::from_secs(10),
            _open: open,
            seen_ids: None,
            schedule: Vec::new(),
            held: false,
            schedule_limit: None,
            service: false,
            service_starting: false,
            allow_private: args.allow_private,
            followed: HashMap::new(),
            max_active: 0,
            handoffs: HashMap::new(),
            offer: None,
            offered: Default::default(),
            clip_on: Arc::new(AtomicBool::new(true)),
            show_welcome: false,
            panel_scroll: 0,
            areas: Areas::default(),
        };
        app.clip_on
            .store(app.prefs.clipboard.unwrap_or(true), Ordering::Relaxed);
        app.schedule = app.prefs.schedule.clone();
        app.max_active = app.prefs.max_active.unwrap_or(queue::DEFAULT_MAX_ACTIVE);
        app.reload();
        // Everything already in the list is old news.
        app.seen_ids = Some(app.items.iter().map(|i| i.entry.id).collect());
        app.welcome();
        if let Err(e) = app.lib.load_sites() {
            app.warn(format!("The site settings aren't used: {e:#}"), &[]);
        }
        app
    }

    async fn run(
        &mut self,
        terminal: &mut DefaultTerminal,
        rx: &mut mpsc::UnboundedReceiver<Msg>,
    ) -> Result<()> {
        let mut tick = tokio::time::interval(Duration::from_millis(120));
        let closing = crate::closing();
        tokio::pin!(closing);
        let mut closed = false;
        loop {
            if !closed {
                terminal.draw(|f| view::render(self, f))?;
            }
            tokio::select! {
                // The window is going away: save what is running first.
                _ = &mut closing, if !closed => {
                    closed = true;
                    self.quit();
                }
                Some(msg) = rx.recv() => self.on_msg(msg),
                _ = tick.tick() => self.tick = self.tick.wrapping_add(1),
            }
            if self.last_reload.elapsed() >= Duration::from_secs(1) {
                self.reload();
                self.follow_schedule();
                // Changed here, or the service just ended.
                self.start_queued();
            }
            self.check_handoffs();
            if let Some(t) = self.quitting
                && (self.running.is_empty() || t.elapsed() > QUIT_GRACE)
            {
                if closed {
                    // There is no terminal left to restore.
                    std::process::exit(0);
                }
                return Ok(());
            }
        }
    }

    // ---- state ----------------------------------------------------------

    fn item(&self, id: u64) -> Option<&Item> {
        self.items.iter().find(|it| it.entry.id == id)
    }

    fn name(&self, id: u64) -> String {
        self.item(id)
            .map(|i| i.entry.display_name())
            .unwrap_or_else(|| format!("#{id}"))
    }

    /// Re-reads the saved list, which other rdm windows may have changed.
    fn reload(&mut self) {
        self.last_reload = Instant::now();
        let list = match self.lib.load() {
            Ok(l) => l,
            Err(e) => return self.hint(format!("cannot read the download list: {e:#}")),
        };
        let now = std::time::SystemTime::now();
        self.service = self.lib.service_running();
        let mut live = self.lib.live();
        let mut items: Vec<Item> = list
            .downloads
            .into_iter()
            .map(|entry| {
                let id = entry.id;
                if let Some(r) = self.running.get(&id) {
                    return Item {
                        status: Status::Downloading,
                        elsewhere: false,
                        bytes: Some(r.downloaded),
                        speed: r.speed,
                        note: None,
                        entry,
                    };
                }
                let status = self.lib.effective(&entry);
                let elsewhere = status == Status::Downloading;
                if elsewhere && let Some(l) = live.remove(&id) {
                    self.seen.remove(&id);
                    return Item {
                        status,
                        elsewhere,
                        bytes: Some(l.downloaded),
                        speed: l.speed,
                        note: l.note,
                        entry: Entry {
                            total: l.total.or(entry.total),
                            ..entry
                        },
                    };
                }
                let saved = if status == Status::Done {
                    None
                } else {
                    entry.saved_progress()
                };
                let bytes = if status == Status::Done {
                    entry.total
                } else {
                    saved.map(|(b, _)| b)
                };
                let mut speed = 0.0;
                match saved {
                    Some((b, at)) if elsewhere => {
                        speed = self.seen.entry(id).or_default().update(b, at, now);
                    }
                    _ => {
                        self.seen.remove(&id);
                    }
                }
                Item {
                    entry,
                    status,
                    elsewhere,
                    bytes,
                    speed,
                    note: None,
                }
            })
            .collect();
        items.sort_by_key(|i| i.entry.id);
        self.items = items;
        self.announce_new();
        self.follow_service();
    }

    /// Logs downloads that appeared in the list from elsewhere, such as a
    /// link sent from the browser, so they show up here as they happen.
    fn announce_new(&mut self) {
        let Some(seen) = &self.seen_ids else { return };
        let fresh: Vec<(u64, String, Source, PathBuf)> = self
            .items
            .iter()
            .filter(|i| !seen.contains(&i.entry.id))
            .map(|i| {
                (
                    i.entry.id,
                    i.entry.display_name(),
                    i.entry.source,
                    i.entry.dir.clone(),
                )
            })
            .collect();
        for (id, name, source, dir) in fresh {
            if let Some(s) = &mut self.seen_ids {
                s.insert(id);
            }
            if source == Source::Browser {
                self.note(
                    "◆",
                    Color::Cyan,
                    format!("#{id} From the browser: {name}"),
                    &[format!("into {}", dir.display())],
                );
            }
        }
    }

    fn hint(&mut self, text: impl Into<String>) {
        self.hint = Some((text.into(), Instant::now()));
    }

    fn save_prefs(&mut self) {
        let (dir, limit, connections, max) =
            (self.dir.clone(), self.limit, self.connections, self.max_active);
        self.change_prefs(|p| {
            p.dir = Some(dir);
            p.limit = limit;
            p.connections = Some(connections);
            p.max_active = Some(max);
        });
    }

    /// Changes saved settings, starting from what is saved now: the
    /// background service and the browser host change some too.
    fn change_prefs(&mut self, f: impl FnOnce(&mut Prefs)) {
        match self.lib.update_prefs(f) {
            Ok(p) => self.prefs = p,
            Err(e) => self.warn(format!("Couldn't save settings: {e:#}"), &[]),
        }
    }

    // ---- picking a download ---------------------------------------------

    fn unfinished(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(|i| i.status != Status::Done)
    }

    /// The download a command without a number means, or an error saying
    /// which numbers would fit.
    fn pick(&self, verb: &str, fits: impl Fn(&Item) -> bool) -> Result<u64, String> {
        let mut c: Vec<&Item> = self.items.iter().filter(|i| fits(i)).collect();
        match c.len() {
            0 => Err(format!("Nothing to {verb}.")),
            1 => Ok(c[0].entry.id),
            _ => {
                c.sort_by_key(|i| std::cmp::Reverse(i.entry.updated));
                let nums: Vec<String> = c.iter().take(6).map(|i| format!("#{}", i.entry.id)).collect();
                Err(format!("Which one? /{verb} {} (or all)", nums.join(", ")))
            }
        }
    }

    fn known(&self, id: u64) -> Result<u64, String> {
        self.item(id)
            .map(|i| i.entry.id)
            .ok_or_else(|| format!("There's no download #{id}. /list shows them all."))
    }
}

/// Where a download running in another process is, and how to stop it.
fn elsewhere_text(e: &Entry) -> (&'static str, &'static str) {
    match e.source {
        Source::Browser => (
            "in the browser",
            "Pause it from the rdm button in the browser toolbar",
        ),
        Source::Rdm => ("in another rdm window", "Pause it there"),
    }
}

/// The host part of a link, for messages.
fn host_of(url: &str) -> String {
    url.split("://")
        .nth(1)
        .and_then(|r| r.split(['/', '?', '#']).next())
        .unwrap_or(url)
        .to_owned()
}

/// A path cut from the left to fit `max` characters.
fn short_path(p: &Path, max: usize) -> String {
    let s = p.display().to_string();
    let n = s.chars().count();
    if n <= max {
        s
    } else {
        format!("…{}", s.chars().skip(n - max + 1).collect::<String>())
    }
}

/// The link without its query string, which may hold access tokens.
fn redact(url: &str) -> String {
    match url.split_once(['?', '#']) {
        Some((base, _)) => format!("{base}?…"),
        None => url.to_owned(),
    }
}

/// Shows a file in the file manager, or opens a folder.
fn open_path(p: &Path) {
    #[cfg(windows)]
    let r = if p.is_file() {
        std::process::Command::new("explorer")
            .arg(format!("/select,{}", p.display()))
            .spawn()
    } else {
        std::process::Command::new("explorer").arg(p).spawn()
    };
    #[cfg(not(windows))]
    let r = std::process::Command::new("xdg-open")
        .arg(if p.is_file() { p.parent().unwrap_or(p) } else { p })
        .spawn();
    let _ = r;
}

#[cfg(test)]
mod tests;
