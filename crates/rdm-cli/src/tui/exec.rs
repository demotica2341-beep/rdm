//! Running a submitted line: commands, `/help` and `/list`.

use super::*;

impl App {
    pub(super) fn submit(&mut self) {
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

    pub(super) fn exec(&mut self, cmd: Command) {
        let r = match cmd {
            Command::Download { url, dir } => {
                self.add(url, dir);
                Ok(())
            }
            Command::DownloadMany(links) => {
                self.add_many(links);
                Ok(())
            }
            Command::Move { id, place } => self.known(id).and_then(|id| self.move_to(id, place)),
            Command::Schedule(change) => self.set_schedule(change),
            Command::Service(change) => self.set_service(change),
            Command::Site(change) => self.set_site(change),
            Command::Notify(on) => {
                self.set_notify(on);
                Ok(())
            }
            Command::List => {
                self.list();
                Ok(())
            }
            Command::Pause(t) => {
                // Waiting ones first, so none starts in a freed slot.
                let waiting = self.waiting();
                if t == Target::All {
                    for &id in &waiting {
                        self.unqueue(id);
                    }
                    if !waiting.is_empty() {
                        self.info(
                            format!("{} waiting download(s) taken out of the queue", waiting.len()),
                            &[],
                        );
                    }
                }
                if t == Target::All && !self.items.iter().any(|i| i.status == Status::Downloading) {
                    if waiting.is_empty() {
                        Err("Nothing to pause.".into())
                    } else {
                        Ok(())
                    }
                } else {
                    self.for_each(t, "pause", |i| i.status == Status::Downloading, Self::pause)
                }
            }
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
            Command::AutoUpdate(on) => {
                self.set_auto_update(on);
                Ok(())
            }
            Command::Update => {
                self.check_for_update(true);
                Ok(())
            }
            Command::Connections(n) => self.set_connections(n),
            Command::Clear => {
                // The welcome box stays: it is the header, not log text.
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

    pub(super) fn for_each(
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

    pub(super) fn help(&mut self) {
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
            ("Ctrl-↑ Ctrl-↓", "scroll the downloads panel"),
            (
                "Mouse wheel",
                "scroll the log, the downloads or the menu under the pointer",
            ),
            ("Shift-drag", "select text (the mouse is used for scrolling)"),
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

    pub(super) fn list(&mut self) {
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
}
