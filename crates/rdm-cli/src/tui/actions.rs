//! What commands do to downloads: start, pause, relink, delete, settings.

use super::*;

impl App {
    /// Starts or resumes download `id`, with a new link if given.
    pub(super) fn start(&mut self, id: u64, new_url: Option<String>) {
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
        if !self.enqueue(id, new_url.as_deref()) {
            return;
        }
        // The background service takes it from the queue.
        if self.uses_service() || self.must_wait(id) {
            return;
        }
        let Some(entry) = self.item(id).map(|i| i.entry.clone()) else {
            return;
        };
        let tracker = match Tracker::resume(&self.lib, id, None, entry.options.clone()) {
            Ok(t) => t,
            Err(e) => {
                // Out of the queue, or it would be tried again and again.
                let _ = self.lib.update(|l| l.dequeue(id));
                self.reload();
                return self.error(format!("{e:#}"), &[]);
            }
        };
        let req = entry.request(&self.lib.sites(), self.connections);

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
                for_now: false,
                relink: None,
                started: Instant::now(),
                from: saved,
            },
        );
        self.reload();
    }

    pub(super) fn add(&mut self, url: String, dir: Option<PathBuf>) {
        let site = self.lib.sites().for_url(&url);
        let dir = dir.or(site.dir).unwrap_or_else(|| self.dir.clone());
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return self.error(format!("Can't use folder {}: {e}", dir.display()), &[]);
        }
        let dir = std::path::absolute(&dir).unwrap_or(dir);
        let options = Options {
            connections: Some(self.connections),
            limit: site.limit.or(self.limit),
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

    /// Several links at once.
    pub(super) fn add_many(&mut self, links: Vec<String>) {
        let n = links.len();
        for url in links {
            self.add(url, None);
        }
        self.info(format!("Added {n} downloads"), &[]);
    }

    pub(super) fn pause(&mut self, id: u64) {
        if let Some(r) = self.running.get_mut(&id) {
            r.pausing = true;
            r.for_now = false;
            r.control.pause();
        } else if self.unqueue(id) {
            self.info(format!("#{id} {} taken out of the queue.", self.name(id)), &[]);
        } else if self.takes_requests(id) {
            self.ask(Control::Pause { id }, "pause");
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

    pub(super) fn relink(&mut self, id: u64, url: String) {
        if let Some(r) = self.running.get_mut(&id) {
            // Pause first; `on_done` starts it again with the new link.
            r.relink = Some(url);
            r.pausing = true;
            r.control.pause();
            return;
        }
        if self.in_service(id) {
            return self.ask(Control::Relink { id, url }, "use the new link for");
        }
        self.info(format!("#{id} New link for {}", self.name(id)), &[]);
        self.start(id, Some(url));
    }

    pub(super) fn delete(&mut self, id: u64) {
        if let Some(r) = self.running.get(&id) {
            // The engine deletes the partial file; `on_done` drops the entry.
            r.control.cancel();
            return;
        }
        self.unqueue(id);
        if self.takes_requests(id) {
            return self.ask(Control::Cancel { id }, "delete");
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

    pub(super) fn forget(&mut self, id: u64) {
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

    pub(super) fn remove(&mut self, id: u64) -> bool {
        if let Err(e) = self.lib.update(|l| l.remove(id)) {
            self.error(format!("Can't save the download list: {e:#}"), &[]);
            return false;
        }
        self.lib.forget_lock(id);
        self.reload();
        true
    }

    pub(super) fn prune(&mut self) {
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

    pub(super) fn open(&mut self, id: u64) {
        let Some(it) = self.item(id) else { return };
        let target = match it.entry.path() {
            Some(p) if p.exists() => p,
            _ => it.entry.dir.clone(),
        };
        open_path(&target);
    }

    pub(super) fn set_dir(&mut self, d: Option<String>) {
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

    pub(super) fn set_limit(&mut self, l: Option<String>) -> Result<(), String> {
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

    pub(super) fn set_connections(&mut self, n: Option<String>) -> Result<(), String> {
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

    pub(super) fn quit(&mut self) {
        if self.quitting.is_some() {
            // Asked again: stop waiting.
            self.quitting = Some(Instant::now() - QUIT_GRACE - Duration::from_secs(1));
            return;
        }
        for r in self.running.values_mut() {
            // One the user just paused stays paused.
            r.for_now |= !r.pausing;
            r.pausing = true;
            r.control.pause();
        }
        self.quitting = Some(Instant::now());
        self.handoffs.clear();
        if !self.running.is_empty() {
            self.info(
                "Pausing downloads and saving progress…",
                &["They go on when you open rdm again. Press Ctrl-C again to quit now.".into()],
            );
        }
    }
}
