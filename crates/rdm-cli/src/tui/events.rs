//! What happens to the manager: download events, keys, and quitting.

use super::*;

impl App {
    pub(super) fn on_msg(&mut self, msg: Msg) {
        match msg {
            Msg::Term(t) => self.on_term(t),
            Msg::Job(id, ev) => self.on_job(id, ev),
            Msg::Done(id, result) => self.on_done(id, result),
            Msg::Clipboard(text) => self.on_clipboard(text),
            Msg::Update(check) => self.on_update(check),
            Msg::Service(r) => self.on_service(r),
        }
    }

    pub(super) fn on_job(&mut self, id: u64, ev: Event) {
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

    pub(super) fn on_done(&mut self, id: u64, result: rdm_core::Result<PathBuf>) {
        let Some(mut r) = self.running.remove(&id) else {
            return;
        };
        if let Some(t) = r.tracker.take() {
            if r.for_now {
                t.finish_for_now(&result);
            } else {
                t.finish(&result);
            }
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
            Err(Error::Paused) if r.relink.is_some() => {}
            Err(Error::Paused) if r.for_now => self.note(
                "‖",
                Color::Yellow,
                format!("#{id} Paused {name}{pct} for now"),
                &["It goes on by itself.".into()],
            ),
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
        if let (Some(url), Err(Error::Paused), None) = (r.relink.take(), &result, self.quitting) {
            self.info(format!("#{id} New link for {name}"), &[]);
            self.start(id, Some(url));
        }
        // A slot is free: start the next one that was waiting.
        self.start_queued();
    }

    pub(super) fn on_term(&mut self, t: Term) {
        match t {
            Term::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k),
            Term::Paste(text) => self.on_paste(&text),
            Term::Mouse(m) => self.on_mouse(m),
            _ => {}
        }
    }

    /// Pasted text goes on the line, except several links on lines of their
    /// own: those are offered as downloads.
    fn on_paste(&mut self, text: &str) {
        let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        let links: Vec<String> = lines
            .iter()
            .filter(|l| command::is_web_url(l))
            .map(|l| l.to_string())
            .collect();
        if links.len() > 1 && self.pending.is_none() && self.quitting.is_none() && self.composer.is_empty() {
            self.pending = Some(Pending::Links(links));
        } else {
            self.composer.paste(text);
        }
    }

    /// The mouse wheel scrolls whatever is under the pointer: the command
    /// menu, the downloads panel, or the log.
    pub(super) fn on_mouse(&mut self, m: crossterm::event::MouseEvent) {
        use crossterm::event::MouseEventKind::{ScrollDown, ScrollUp};
        let up = match m.kind {
            ScrollUp => true,
            ScrollDown => false,
            _ => return,
        };
        let at = ratatui::layout::Position::new(m.column, m.row);
        if self.areas.menu.is_some_and(|r| r.contains(at)) {
            if up {
                self.composer.up();
            } else {
                self.composer.down();
            }
        } else if self.areas.panel.contains(at) {
            self.scroll_panel(up);
        } else if self.areas.log.contains(at) {
            self.scroll = if up {
                self.scroll.saturating_add(3)
            } else {
                self.scroll.saturating_sub(3)
            };
        }
    }

    /// One row up or down in the downloads panel. The view keeps it in range.
    pub(super) fn scroll_panel(&mut self, up: bool) {
        self.panel_scroll = if up {
            self.panel_scroll.saturating_sub(1)
        } else {
            self.panel_scroll.saturating_add(1)
        };
    }

    pub(super) fn on_key(&mut self, k: KeyEvent) {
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
                (Pending::Links(links), true) => self.add_many(links),
                (Pending::Links(_), false) => self.info("Nothing was downloaded.", &[]),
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
            KeyCode::Up if ctrl => self.scroll_panel(true),
            KeyCode::Down if ctrl => self.scroll_panel(false),
            KeyCode::Up => self.composer.up(),
            KeyCode::Down => self.composer.down(),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_add(10),
            KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(10),
            KeyCode::End if ctrl => self.scroll = 0,
            KeyCode::Home if ctrl => self.scroll = usize::MAX / 2,
            KeyCode::Char('l') if ctrl => {
                // The welcome box stays: it is the header, not log text.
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

    pub(super) fn ctrl_c(&mut self) {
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
