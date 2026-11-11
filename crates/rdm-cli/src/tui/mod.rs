//! `rdm` with no URL: an interactive download manager in the style of a
//! coding-agent terminal UI. A scrolling activity log fills the screen, the
//! running downloads sit in a live panel above a prompt, and everything is
//! done by pasting a link or typing a slash command.
//!
//! Downloads come from the saved list (see [`crate::library`]), so the panel
//! also shows downloads started with `rdm <link>` in other windows and ones
//! cut off by closing the terminal or shutting down the PC.

mod clipboard;
mod command;
mod composer;
mod queue;
mod remote;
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
use rdm_core::{Downloader, Error, Event, JobControl, Request};
use tokio::sync::mpsc;

use self::command::{COMMANDS, Command, Target};
use self::composer::Composer;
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
    let mut terminal = ratatui::init();
    let _ = crossterm::execute!(std::io::stdout(), event::EnableBracketedPaste);
    let result = app.run(&mut terminal, &mut rx).await;
    let _ = crossterm::execute!(std::io::stdout(), event::DisableBracketedPaste);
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
    /// Start again once the pause completes: with a new link, or with the
    /// same one to apply a new speed limit.
    again: Option<Again>,
    started: Instant,
    /// Bytes already on disk when this run began.
    from: u64,
}

enum Again {
    Link(String),
    Same,
}

/// One download, as the screen shows it.
struct Item {
    entry: Entry,
    status: Status,
    /// Being run by another rdm window.
    elsewhere: bool,
    bytes: Option<u64>,
    speed: f64,
}

/// A question waiting for y/n in the prompt.
enum Pending {
    Delete(u64),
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
    /// Bytes and time seen last, for speeds of downloads run elsewhere.
    seen: HashMap<u64, (u64, Instant)>,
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
    /// Downloads waiting for a free slot, in order, with a new link if
    /// one was given.
    queue: std::collections::VecDeque<(u64, Option<String>)>,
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
            queue: Default::default(),
            max_active: 0,
            handoffs: HashMap::new(),
            offer: None,
            offered: Default::default(),
            clip_on: Arc::new(AtomicBool::new(true)),
        };
        app.clip_on
            .store(app.prefs.clipboard.unwrap_or(true), Ordering::Relaxed);
        app.max_active = app.prefs.max_active.unwrap_or(queue::DEFAULT_MAX_ACTIVE);
        app.reload();
        // Everything already in the list is old news.
        app.seen_ids = Some(app.items.iter().map(|i| i.entry.id).collect());
        app.welcome();
        app
    }

    async fn run(
        &mut self,
        terminal: &mut DefaultTerminal,
        rx: &mut mpsc::UnboundedReceiver<Msg>,
    ) -> Result<()> {
        let mut tick = tokio::time::interval(Duration::from_millis(120));
        loop {
            terminal.draw(|f| view::render(self, f))?;
            tokio::select! {
                Some(msg) = rx.recv() => self.on_msg(msg),
                _ = tick.tick() => self.tick = self.tick.wrapping_add(1),
            }
            if self.last_reload.elapsed() >= Duration::from_secs(1) {
                self.reload();
            }
            self.check_handoffs();
            if let Some(t) = self.quitting
                && (self.running.is_empty() || t.elapsed() > QUIT_GRACE)
            {
                return Ok(());
            }
        }
    }

    // ---- log ------------------------------------------------------------

    fn push(&mut self, lines: Vec<Line<'static>>) {
        self.log.extend(lines);
        self.log.push(Line::default());
        if self.log.len() > LOG_CAP {
            self.log.drain(..self.log.len() - LOG_CAP);
        }
        // New output brings the view back to the bottom.
        self.scroll = 0;
    }

    /// A log entry: a colored marker and text, then dim detail lines.
    fn note(&mut self, marker: &str, color: Color, text: impl Into<String>, details: &[String]) {
        let mut lines = vec![Line::from(vec![
            Span::styled(format!("{marker} "), Style::new().fg(color)),
            Span::raw(text.into()),
        ])];
        for (i, d) in details.iter().enumerate() {
            let lead = if i == 0 { "  ⎿  " } else { "     " };
            lines.push(Line::from(vec![
                Span::styled(lead, dim()),
                Span::styled(d.clone(), dim()),
            ]));
        }
        self.push(lines);
    }

    fn info(&mut self, text: impl Into<String>, details: &[String]) {
        self.note("●", Color::Cyan, text, details);
    }

    fn ok(&mut self, text: impl Into<String>, details: &[String]) {
        self.note("✓", Color::Green, text, details);
    }

    fn warn(&mut self, text: impl Into<String>, details: &[String]) {
        self.note("!", Color::Yellow, text, details);
    }

    fn error(&mut self, text: impl Into<String>, details: &[String]) {
        self.note("✗", Color::Red, text, details);
    }

    fn welcome(&mut self) {
        let unfinished = self
            .items
            .iter()
            .filter(|i| i.status != Status::Done && i.status != Status::Downloading)
            .count();
        let w = 58;
        let edge =
            |l: &str, r: &str| Line::styled(format!("{l}{}{r}", "─".repeat(w)), Style::new().fg(ACCENT));
        let row = |spans: Vec<Span<'static>>| {
            let used: usize = spans.iter().map(|s| s.content.chars().count()).sum();
            let mut v = vec![Span::styled("│ ", Style::new().fg(ACCENT))];
            v.extend(spans);
            v.push(Span::raw(" ".repeat(w.saturating_sub(used + 1))));
            v.push(Span::styled("│", Style::new().fg(ACCENT)));
            Line::from(v)
        };
        let mut lines = vec![
            edge("╭", "╮"),
            row(vec![
                Span::styled("✻ ", Style::new().fg(ACCENT)),
                Span::styled("Welcome to rdm", Style::new().add_modifier(Modifier::BOLD)),
                Span::styled(format!("  v{}", env!("CARGO_PKG_VERSION")), dim()),
            ]),
            row(vec![]),
            row(vec![Span::styled(
                "Paste a link and press Enter to download it.",
                dim(),
            )]),
            row(vec![Span::styled("Type / for commands, /help for keys.", dim())]),
            row(vec![]),
            row(vec![Span::styled(
                format!("saving to {}", short_path(&self.dir, w - 13)),
                dim(),
            )]),
            edge("╰", "╯"),
        ];
        lines.push(Line::default());
        self.log.extend(lines);
        if unfinished > 0 {
            self.info(
                format!("{unfinished} unfinished download(s) from before"),
                &["/resume all to continue them, /list to see them".into()],
            );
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
        let now = Instant::now();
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
                        entry,
                    };
                }
                let status = self.lib.effective(&entry);
                let elsewhere = status == Status::Downloading;
                let bytes = if status == Status::Done {
                    entry.total
                } else {
                    entry.saved_bytes()
                };
                let mut speed = 0.0;
                if elsewhere && let Some(b) = bytes {
                    if let Some((prev, at)) = self.seen.get(&id) {
                        let secs = now.duration_since(*at).as_secs_f64();
                        if secs > 0.0 && b >= *prev {
                            speed = (b - prev) as f64 / secs;
                        }
                    }
                    self.seen.insert(id, (b, now));
                }
                Item {
                    entry,
                    status,
                    elsewhere,
                    bytes,
                    speed,
                }
            })
            .collect();
        items.sort_by_key(|i| i.entry.id);
        self.items = items;
        self.announce_new();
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
        self.prefs = Prefs {
            dir: Some(self.dir.clone()),
            limit: self.limit,
            connections: Some(self.connections),
            max_active: Some(self.max_active),
            ..self.prefs.clone()
        };
        if let Err(e) = self.lib.save_prefs(&self.prefs) {
            self.warn(format!("Couldn't save settings: {e:#}"), &[]);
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

    // ---- commands -------------------------------------------------------

    fn submit(&mut self) {
        let line = self.composer.take();
        if line.is_empty() {
            return;
        }
        self.push(vec![Line::from(vec![
            Span::styled("> ", dim()),
            Span::styled(line.clone(), Style::new().fg(Color::Gray)),
        ])]);
        // The echoed line and its answer belong together.
        self.log.pop();
        match command::parse(&line) {
            Ok(cmd) => self.exec(cmd),
            Err(e) => self.error(e, &[]),
        }
    }

    fn exec(&mut self, cmd: Command) {
        let r = match cmd {
            Command::Download { url, dir } => {
                self.add(url, dir);
                Ok(())
            }
            Command::List => {
                self.list();
                Ok(())
            }
            Command::Pause(t) => self.for_each(t, "pause", |i| i.status == Status::Downloading, Self::pause),
            Command::Resume(t) => self.for_each(
                t,
                "resume",
                |i| !matches!(i.status, Status::Done | Status::Downloading),
                Self::resume,
            ),
            Command::Link { id, url } => {
                let id = match id {
                    Some(id) => self.known(id),
                    None => self
                        .pick("link", |i| i.status == Status::LinkExpired)
                        .or_else(|_| self.pick("link", |i| i.status != Status::Done)),
                };
                id.map(|id| self.relink(id, url))
            }
            Command::Delete(id) => self.known(id).map(|id| {
                self.pending = Some(Pending::Delete(id));
            }),
            Command::Forget(id) => self.known(id).map(|id| self.forget(id)),
            Command::Prune => {
                self.prune();
                Ok(())
            }
            Command::Open(id) => {
                let id = id.map(|id| self.known(id)).or_else(|| {
                    self.items
                        .iter()
                        .max_by_key(|i| i.entry.updated)
                        .map(|i| Ok(i.entry.id))
                });
                match id {
                    Some(Ok(id)) => {
                        self.open(id);
                        Ok(())
                    }
                    Some(Err(e)) => Err(e),
                    None => {
                        open_path(&self.dir);
                        Ok(())
                    }
                }
            }
            Command::Dir(d) => {
                self.set_dir(d);
                Ok(())
            }
            Command::Limit(l) => self.set_limit(l),
            Command::LimitOne { id, rate } => self.known(id).and_then(|id| self.set_limit_one(id, &rate)),
            Command::Max(n) => self.set_max(n),
            Command::Clipboard(on) => {
                self.set_clipboard(on);
                Ok(())
            }
            Command::Update => {
                self.check_for_update(true);
                Ok(())
            }
            Command::Connections(n) => self.set_connections(n),
            Command::Clear => {
                self.log.clear();
                self.scroll = 0;
                Ok(())
            }
            Command::Help => {
                self.help();
                Ok(())
            }
            Command::Quit => {
                self.quit();
                Ok(())
            }
        };
        if let Err(e) = r {
            self.error(e, &[]);
        }
    }

    fn for_each(
        &mut self,
        t: Target,
        verb: &str,
        fits: impl Fn(&Item) -> bool,
        mut act: impl FnMut(&mut Self, u64),
    ) -> Result<(), String> {
        let ids: Vec<u64> = match t {
            Target::One(id) => vec![self.known(id)?],
            Target::Default => vec![self.pick(verb, &fits)?],
            Target::All => {
                let ids: Vec<u64> = self
                    .items
                    .iter()
                    .filter(|i| fits(i))
                    .map(|i| i.entry.id)
                    .collect();
                if ids.is_empty() {
                    return Err(format!("Nothing to {verb}."));
                }
                ids
            }
        };
        for id in ids {
            act(self, id);
        }
        Ok(())
    }

    fn help(&mut self) {
        let mut lines = vec![Line::styled(
            "Commands",
            Style::new().add_modifier(Modifier::BOLD),
        )];
        for s in COMMANDS {
            lines.push(Line::from(vec![
                Span::styled(format!("  {:<13}", s.name), Style::new().fg(ACCENT)),
                Span::styled(format!("{:<17}", s.args), dim()),
                Span::raw(s.about),
            ]));
        }
        lines.push(Line::default());
        lines.push(Line::styled("Keys", Style::new().add_modifier(Modifier::BOLD)));
        for (k, what) in [
            (
                "Enter",
                "run the line; a pasted link downloads into the current folder",
            ),
            (
                "Tab",
                "complete a command, or take the copied link offered in the prompt",
            ),
            ("↑ ↓", "pick from the command menu, or go through earlier lines"),
            ("PgUp PgDn", "scroll the log (Ctrl-End jumps to the bottom)"),
            ("Esc", "close the menu, or clear the line"),
            ("Ctrl-U Ctrl-W", "clear the line, delete a word"),
            ("Ctrl-L", "clear the screen"),
            (
                "Ctrl-C",
                "clear the line; twice to quit (downloads are paused first)",
            ),
        ] {
            lines.push(Line::from(vec![
                Span::styled(format!("  {k:<15}"), Style::new().fg(ACCENT)),
                Span::raw(what),
            ]));
        }
        lines.push(Line::default());
        lines.push(Line::styled(
            "  Downloads are numbered (#3). Commands without a number act on the obvious one.",
            dim(),
        ));
        self.push(lines);
    }

    fn list(&mut self) {
        if self.items.is_empty() {
            return self.info("No downloads yet. Paste a link to start one.", &[]);
        }
        let mut lines = vec![Line::styled(
            format!("{} download(s)", self.items.len()),
            Style::new().add_modifier(Modifier::BOLD),
        )];
        for it in &self.items {
            let (label, color) = view::status_label(it, self.running.get(&it.entry.id));
            let total = it
                .entry
                .total
                .map(|t| human(t as f64))
                .unwrap_or_else(|| "?".into());
            let pct = match (it.bytes, it.entry.total) {
                (Some(b), Some(t)) if t > 0 => format!("{:5.1}%", b as f64 * 100.0 / t as f64),
                _ => "      ".into(),
            };
            lines.push(Line::from(vec![
                Span::styled(format!("  #{:<4}", it.entry.id), Style::new().fg(ACCENT)),
                Span::styled(format!("{:<13}", label), Style::new().fg(color)),
                Span::raw(format!("{pct}  {total:>10}  ")),
                Span::raw(it.entry.display_name()),
            ]));
            lines.push(Line::styled(
                format!(
                    "         {}  ·  {}",
                    it.entry.dir.display(),
                    redact(&it.entry.url)
                ),
                dim(),
            ));
        }
        self.push(lines);
    }

    // ---- actions --------------------------------------------------------

    /// Starts or resumes download `id`, with a new link if given.
    fn start(&mut self, id: u64, new_url: Option<String>) {
        if self.running.contains_key(&id) {
            return self.info(format!("#{id} {} is already downloading.", self.name(id)), &[]);
        }
        let Some(item) = self.item(id) else { return };
        let entry = item.entry.clone();
        let saved = item.bytes.unwrap_or(0);
        if item.status == Status::Done && new_url.is_none() {
            return self.info(
                format!("#{id} {} is already finished.", entry.display_name()),
                &[],
            );
        }
        if item.elsewhere {
            let (where_, hint) = elsewhere_text(&entry);
            return self.error(
                format!("#{id} {} is running {where_}.", entry.display_name()),
                &[format!("{hint} first.")],
            );
        }
        if self.must_wait(id, &new_url) {
            return;
        }
        let tracker = match Tracker::resume(&self.lib, id, new_url.as_deref(), entry.options.clone()) {
            Ok(t) => t,
            Err(e) => return self.error(format!("{e:#}"), &[]),
        };
        let url = new_url.unwrap_or(entry.url);
        let mut req = Request::new(url, &entry.dir);
        // The saved name, so a new link finds the partial file even if the
        // server names the file differently now.
        req.file_name = entry.file_name.clone();
        req.connections = entry.options.connections.or(Some(self.connections));
        // The download's own limit. The default for new downloads was
        // copied into it when it was added, so `/limit 3 off` really is off.
        req.rate_limit = entry.options.limit.and_then(std::num::NonZeroU32::new);
        req.sequential = entry.options.sequential;
        req.sha256 = entry.options.sha256.clone();

        let (control, mut events, handle) = self.dl.start(req).into_parts();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            while let Some(ev) = events.recv().await {
                let _ = tx.send(Msg::Job(id, ev));
            }
            let result = handle
                .await
                .unwrap_or_else(|e| Err(Error::Internal(format!("download task failed: {e}"))));
            let _ = tx.send(Msg::Done(id, result));
        });
        self.running.insert(
            id,
            Run {
                control,
                tracker: Some(tracker),
                downloaded: saved,
                total: entry.total,
                speed: 0.0,
                connections: 0,
                note: None,
                pausing: false,
                again: None,
                started: Instant::now(),
                from: saved,
            },
        );
        self.reload();
    }

    fn add(&mut self, url: String, dir: Option<PathBuf>) {
        let dir = dir.unwrap_or_else(|| self.dir.clone());
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return self.error(format!("Can't use folder {}: {e}", dir.display()), &[]);
        }
        let dir = std::path::absolute(&dir).unwrap_or(dir);
        let options = Options {
            connections: Some(self.connections),
            limit: self.limit,
            ..Options::default()
        };
        let id = match self.lib.update(|l| {
            l.find_unfinished(&url, &dir, None)
                .unwrap_or_else(|| l.add(url.clone(), dir.clone(), None, options))
        }) {
            Ok(id) => id,
            Err(e) => return self.error(format!("Can't save the download list: {e:#}"), &[]),
        };
        self.reload();
        self.info(format!("#{id} Connecting to {}", host_of(&url)), &[]);
        self.start(id, None);
    }

    fn pause(&mut self, id: u64) {
        if let Some(r) = self.running.get_mut(&id) {
            r.pausing = true;
            r.control.pause();
        } else if self.unqueue(id) {
            self.info(format!("#{id} {} taken out of the queue.", self.name(id)), &[]);
        } else if self.in_browser(id) {
            self.ask_browser(Control::Pause { id }, "pause");
        } else if let Some(item) = self.item(id).filter(|i| i.elsewhere) {
            let (where_, hint) = elsewhere_text(&item.entry);
            self.error(
                format!("#{id} {} is running {where_}.", self.name(id)),
                &[format!("{hint}.")],
            );
        } else {
            self.info(format!("#{id} {} isn't running.", self.name(id)), &[]);
        }
    }

    fn relink(&mut self, id: u64, url: String) {
        if let Some(r) = self.running.get_mut(&id) {
            // Pause first; `on_done` starts it again with the new link.
            r.again = Some(Again::Link(url));
            r.pausing = true;
            r.control.pause();
            return;
        }
        self.info(format!("#{id} New link for {}", self.name(id)), &[]);
        self.start(id, Some(url));
    }

    fn delete(&mut self, id: u64) {
        if let Some(r) = self.running.get(&id) {
            // The engine deletes the partial file; `on_done` drops the entry.
            r.control.cancel();
            return;
        }
        self.unqueue(id);
        if self.in_browser(id) {
            return self.ask_browser(Control::Cancel { id }, "delete");
        }
        let Some(item) = self.item(id) else { return };
        if item.elsewhere {
            return self.error(
                format!("#{id} is running in another rdm window."),
                &["Stop it there first.".into()],
            );
        }
        let finished = item.status == Status::Done;
        let name = item.entry.display_name();
        if !finished && let Some(path) = item.entry.path() {
            let part = rdm_core::sink::part_path(&path);
            let _ = std::fs::remove_file(rdm_core::state::state_path(&part));
            let _ = std::fs::remove_file(&part);
        }
        if self.remove(id) {
            if finished {
                self.ok(
                    format!("Removed #{id} {name} from the list"),
                    &["The finished file is kept.".into()],
                );
            } else {
                self.ok(format!("Deleted #{id} {name} and its partial file"), &[]);
            }
        }
    }

    fn forget(&mut self, id: u64) {
        if self.running.contains_key(&id) || self.item(id).is_some_and(|i| i.elsewhere) {
            return self.error(format!("#{id} is running. Pause it first."), &[]);
        }
        let name = self.name(id);
        if self.remove(id) {
            self.ok(
                format!("Removed #{id} {name} from the list"),
                &["Its files are kept.".into()],
            );
        }
    }

    fn remove(&mut self, id: u64) -> bool {
        if let Err(e) = self.lib.update(|l| l.remove(id)) {
            self.error(format!("Can't save the download list: {e:#}"), &[]);
            return false;
        }
        self.lib.forget_lock(id);
        self.reload();
        true
    }

    fn prune(&mut self) {
        match self.lib.update(|l| {
            let before = l.downloads.len();
            l.downloads.retain(|e| e.status != Status::Done);
            before - l.downloads.len()
        }) {
            Ok(0) => self.info("No finished downloads to remove.", &[]),
            Ok(n) => self.ok(
                format!("Removed {n} finished download(s) from the list"),
                &["The files are kept.".into()],
            ),
            Err(e) => self.error(format!("Can't save the download list: {e:#}"), &[]),
        }
        self.reload();
    }

    fn open(&mut self, id: u64) {
        let Some(it) = self.item(id) else { return };
        let target = match it.entry.path() {
            Some(p) if p.exists() => p,
            _ => it.entry.dir.clone(),
        };
        open_path(&target);
    }

    fn set_dir(&mut self, d: Option<String>) {
        let Some(d) = d else {
            return self.info(format!("New downloads go to {}", self.dir.display()), &[]);
        };
        let p = PathBuf::from(&d);
        if let Err(e) = std::fs::create_dir_all(&p) {
            return self.error(format!("Can't use folder {d}: {e}"), &[]);
        }
        self.dir = std::path::absolute(&p).unwrap_or(p);
        self.save_prefs();
        self.ok(format!("New downloads go to {}", self.dir.display()), &[]);
    }

    fn set_limit(&mut self, l: Option<String>) -> Result<(), String> {
        match l.as_deref() {
            None => {
                let now = self.limit.map(|b| format!("{}/s", human(b as f64)));
                self.info(
                    format!(
                        "Speed limit for new downloads: {}",
                        now.as_deref().unwrap_or("none")
                    ),
                    &["/limit 2M to set one, /limit off to remove it".into()],
                );
                return Ok(());
            }
            Some("off" | "none" | "0") => self.limit = None,
            Some(r) => self.limit = Some(crate::parse_rate(r)?.get()),
        }
        self.save_prefs();
        let now = self.limit.map(|b| format!("{}/s", human(b as f64)));
        self.ok(
            format!(
                "Speed limit for new downloads: {}",
                now.as_deref().unwrap_or("none")
            ),
            &["Downloads already in the list keep their own limit.".into()],
        );
        Ok(())
    }

    fn set_connections(&mut self, n: Option<String>) -> Result<(), String> {
        if let Some(n) = n {
            let n: usize = n
                .parse()
                .ok()
                .filter(|n| (1..=64).contains(n))
                .ok_or("Connections must be a number from 1 to 64")?;
            self.connections = n;
            self.save_prefs();
        }
        self.info(
            format!("New downloads start with {} connections", self.connections),
            &[],
        );
        Ok(())
    }

    fn quit(&mut self) {
        if self.quitting.is_some() {
            // Asked again: stop waiting.
            self.quitting = Some(Instant::now() - QUIT_GRACE - Duration::from_secs(1));
            return;
        }
        for r in self.running.values_mut() {
            r.pausing = true;
            r.control.pause();
        }
        self.quitting = Some(Instant::now());
        self.queue.clear();
        self.handoffs.clear();
        if !self.running.is_empty() {
            self.info(
                "Pausing downloads and saving progress…",
                &["Press Ctrl-C again to quit now.".into()],
            );
        }
    }

    // ---- events ---------------------------------------------------------

    fn on_msg(&mut self, msg: Msg) {
        match msg {
            Msg::Term(t) => self.on_term(t),
            Msg::Job(id, ev) => self.on_job(id, ev),
            Msg::Done(id, result) => self.on_done(id, result),
            Msg::Clipboard(text) => self.on_clipboard(text),
            Msg::Update(check) => self.on_update(check),
        }
    }

    fn on_job(&mut self, id: u64, ev: Event) {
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
                r.total = total;
                r.downloaded = resumed_from;
                r.from = resumed_from;
                let busy = match &r.tracker {
                    Some(t) => t.started(&file_name, total).err(),
                    None => None,
                };
                if busy.as_ref().is_some_and(|e| e.is::<Busy>()) {
                    r.control.pause();
                    r.pausing = true;
                }
                let dir = self.item(id).map(|i| i.entry.dir.clone()).unwrap_or_default();
                let size = total
                    .map(|t| human(t as f64))
                    .unwrap_or_else(|| "unknown size".into());
                let mut details = vec![format!("into {}", dir.display())];
                if resumed_from > 0 {
                    details.push(format!(
                        "continuing from {}{}",
                        human(resumed_from as f64),
                        total
                            .map(|t| format!(" ({:.1}%)", resumed_from as f64 * 100.0 / t.max(1) as f64))
                            .unwrap_or_default()
                    ));
                }
                self.info(format!("#{id} Downloading {file_name} ({size})"), &details);
                if let Some(e) = busy {
                    self.error(format!("{e:#}"), &[]);
                }
                self.reload();
            }
            Event::Progress(p) => {
                r.downloaded = p.downloaded;
                r.total = p.total.or(r.total);
                r.speed = p.bytes_per_sec;
                r.connections = p.connections;
                if p.connections > 0 {
                    r.note = None;
                }
                if let Some(it) = self.items.iter_mut().find(|it| it.entry.id == id) {
                    it.bytes = Some(p.downloaded);
                    it.speed = p.bytes_per_sec;
                }
            }
            Event::Retrying { attempt, reason, .. } => r.note = Some(format!("retry {attempt}: {reason}")),
            Event::Restarted { reason } => {
                let name = self.name(id);
                self.warn(format!("#{id} {name}: starting over"), &[reason]);
            }
            Event::FallbackSingleStream { reason } => {
                let name = self.name(id);
                self.warn(format!("#{id} {name}: switching to one connection"), &[reason]);
            }
            _ => {}
        }
    }

    fn on_done(&mut self, id: u64, result: rdm_core::Result<PathBuf>) {
        let Some(mut r) = self.running.remove(&id) else {
            return;
        };
        if let Some(t) = r.tracker.take() {
            t.finish(&result);
        }
        let name = self.name(id);
        let pct = r
            .total
            .filter(|&t| t > 0)
            .map(|t| format!(" at {:.1}%", r.downloaded as f64 * 100.0 / t as f64))
            .unwrap_or_default();
        match &result {
            Ok(path) => {
                let secs = r.started.elapsed().as_secs_f64();
                let got = r.downloaded.saturating_sub(r.from) as f64;
                let size = r.total.map(|t| human(t as f64)).unwrap_or_default();
                let mut d = vec![path.display().to_string()];
                if secs >= 1.0 {
                    d.push(format!(
                        "{} in {}, average {}/s",
                        human(got),
                        crate::eta(secs),
                        human(got / secs)
                    ));
                }
                self.ok(format!("#{id} Finished {name} ({size})"), &d);
            }
            Err(Error::Paused) if r.again.is_some() => {}
            Err(Error::Paused) => self.note(
                "‖",
                Color::Yellow,
                format!("#{id} Paused {name}{pct}"),
                &[format!("/resume {id} to continue")],
            ),
            Err(Error::Cancelled) => self.ok(format!("Deleted #{id} {name} and its partial file"), &[]),
            Err(e @ Error::LinkExpired(_))
                if self.item(id).is_some_and(|i| i.entry.source == Source::Browser) =>
            {
                // The browser sent its login cookies with this download.
                // They are never saved, so this window can't send them.
                self.error(
                    format!("#{id} {name}: {e}"),
                    &[
                        "This download came from the browser and may need your login there.".into(),
                        "Resume it from the rdm button in the browser. Your progress is kept.".into(),
                        format!("If the link itself expired: /link {id} <new link>"),
                    ],
                )
            }
            Err(e @ Error::LinkExpired(_)) => self.error(
                format!("#{id} {name}: {e}"),
                &[
                    "The link has probably expired. Your progress is kept.".into(),
                    format!("Get a new link from the website, then: /link {id} <new link>"),
                ],
            ),
            Err(e) => self.error(
                format!("#{id} {name}: {e}"),
                &[format!("/resume {id} to try again")],
            ),
        }
        self.reload();
        match (r.again.take(), &result, self.quitting) {
            (Some(Again::Link(url)), Err(Error::Paused), None) => {
                self.info(format!("#{id} New link for {name}"), &[]);
                self.start(id, Some(url));
            }
            (Some(Again::Same), Err(Error::Paused), None) => self.start(id, None),
            _ => {}
        }
        // A slot is free: start the next one that was waiting.
        self.start_queued();
    }

    fn on_term(&mut self, t: Term) {
        match t {
            Term::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k),
            Term::Paste(text) => self.composer.paste(&text),
            _ => {}
        }
    }

    fn on_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && k.code == KeyCode::Char('c') {
            return self.ctrl_c();
        }
        self.quit_armed = None;
        if self.quitting.is_some() {
            return;
        }
        if let Some(p) = self.pending.take() {
            let yes = matches!(k.code, KeyCode::Char('y' | 'Y'));
            match (p, yes) {
                (Pending::Delete(id), true) => self.delete(id),
                (Pending::Delete(_), false) => self.info("Kept it.", &[]),
            }
            return;
        }
        let menu_open = !self.composer.menu_items().is_empty();
        match k.code {
            KeyCode::Enter if menu_open => {
                let spec = self.composer.menu_selected().expect("menu is open");
                // Run commands whose arguments are optional; fill in the
                // others so the user can type what they need.
                self.composer.complete();
                if spec.args.is_empty() || spec.args.starts_with('[') {
                    self.submit();
                }
            }
            KeyCode::Enter => self.submit(),
            KeyCode::Tab if menu_open => self.composer.complete(),
            KeyCode::Tab if self.composer.is_empty() && self.offer.is_some() => self.accept_offer(),
            KeyCode::Up => self.composer.up(),
            KeyCode::Down => self.composer.down(),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_add(10),
            KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(10),
            KeyCode::End if ctrl => self.scroll = 0,
            KeyCode::Home if ctrl => self.scroll = usize::MAX / 2,
            KeyCode::Char('l') if ctrl => {
                self.log.clear();
                self.scroll = 0;
            }
            KeyCode::Esc if self.composer.is_empty() && self.offer.is_some() => self.offer = None,
            KeyCode::Esc => self.composer.clear(),
            KeyCode::Char('?') if self.composer.is_empty() => self.exec(Command::Help),
            _ => {
                self.composer.key(k);
            }
        }
    }

    fn ctrl_c(&mut self) {
        if self.quitting.is_some() {
            return self.quit();
        }
        if self.pending.take().is_some() || !self.composer.is_empty() {
            self.composer.clear();
            return;
        }
        match self.quit_armed {
            Some(t) if t.elapsed() < QUIT_ARM => self.quit(),
            _ => {
                self.quit_armed = Some(Instant::now());
                self.hint("Press Ctrl-C again to quit");
            }
        }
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
