//! One run of one download inside a host session: waiting for a slot,
//! running the engine, forwarding its events, and the final message.

use super::*;

/// Deletes `name.part` and `name.part.rdm` in `dir`. `name` must already be a
/// plain, sanitized file name; anything else is ignored.
pub(super) fn discard(dir: &std::path::Path, name: &str) {
    if rdm_core::sink::sanitize_filename(name) != name {
        tracing::warn!("refusing to discard an unsafe file name");
        return;
    }
    let Ok(dir) = rdm_core::sink::canonical_dir(dir) else {
        return;
    };
    let Ok(path) = rdm_core::sink::path_in_dir(&dir, name) else {
        return;
    };
    let part = rdm_core::sink::part_path(&path);
    for p in [rdm_core::state::state_path(&part), part] {
        if let Err(e) = std::fs::remove_file(&p)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(error = %e, "could not delete partial file");
        }
    }
}

/// One run of one download, from queue to a final message.
pub(super) struct Job {
    pub(super) id: String,
    pub(super) req: Request,
    pub(super) run: Running,
    pub(super) hub: Hub,
    /// This run's entry in the shared download list, held while it runs.
    pub(super) tracker: Option<Tracker>,
}

impl Job {
    fn send(&self, msg: Outgoing) {
        self.hub.tell(msg);
    }

    /// Records the download in the shared list, so the rdm TUI shows it.
    /// Returns false if another rdm window is running the same download.
    fn track(&mut self) -> bool {
        let Some(lib) = &self.hub.env.library else {
            return true;
        };
        let dir = std::path::absolute(&self.req.dest_dir).unwrap_or_else(|_| self.req.dest_dir.clone());
        let options = Options {
            limit: self.req.rate_limit.map(NonZeroU32::get),
            ..Options::default()
        };
        match Tracker::begin_from(
            lib,
            Source::Browser,
            &self.req.url,
            &dir,
            self.req.file_name.as_deref(),
            options,
        ) {
            Ok(t) => {
                if let Some(e) = self.hub.jobs.lock().expect("jobs lock").get_mut(&self.id) {
                    e.lib_id = Some(t.id);
                }
                self.tracker = Some(t);
                true
            }
            Err(e) if e.is::<Busy>() => false,
            Err(e) => {
                tracing::warn!(error = %e, "could not record the download in the list");
                true
            }
        }
    }

    pub(super) async fn run(mut self) {
        if !self.track() {
            if let Some(e) = self.hub.jobs.lock().expect("jobs lock").get_mut(&self.id) {
                e.run = None;
            }
            // Two jobs on one partial file would corrupt it.
            return self.send(Outgoing::Failed {
                id: self.id.clone(),
                error: "this file is already downloading (in the browser or an rdm window)".into(),
            });
        }
        let result = loop {
            let Some(_permit) = self.turn().await else {
                // Stopped while waiting: the engine isn't running.
                break Err(if self.run.is_cancel() {
                    Error::Cancelled
                } else {
                    Error::Paused
                });
            };
            // A limit set while this job waited.
            if let Some(e) = self.hub.jobs.lock().expect("jobs lock").get(&self.id) {
                self.req.rate_limit = e.req.rate_limit;
            }
            let result = self.download().await;
            // Paused by the schedule, not the user: wait to go on.
            if matches!(result, Err(Error::Paused)) && self.run.renew() {
                continue;
            }
            break result;
        };
        self.finish(result);
    }

    /// Waits until the schedule allows downloading and a slot is free.
    /// `None` if the user stopped the download meanwhile.
    async fn turn(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        let slots = &self.hub.slots;
        let mut hold = self.hub.hold.subscribe();
        if !self.hub.held()
            && let Ok(p) = slots.clone().try_acquire_owned()
        {
            return Some(p);
        }
        self.send(Outgoing::Queued { id: self.id.clone() });
        let wait = async {
            loop {
                hold.wait_for(|h| !*h).await.ok()?;
                let p = slots.clone().acquire_owned().await.ok()?;
                if !self.hub.held() {
                    return Some(p);
                }
            }
        };
        tokio::select! {
            p = wait => p,
            _ = self.run.wake.cancelled() => None,
        }
    }

    async fn download(&self) -> rdm_core::Result<PathBuf> {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let fwd = async {
            while let Some(ev) = rx.recv().await {
                self.on_event(ev);
            }
        };
        let control = self.run.control().clone();
        let dl = self
            .hub
            .dl
            .clone()
            .download(self.req.clone(), Some(tx), control.clone());
        let mut hold = self.hub.hold.subscribe();
        let schedule = async {
            if hold.wait_for(|h| *h).await.is_ok() {
                control.pause();
            }
            std::future::pending::<()>().await
        };
        tokio::select! {
            (res, ()) = async { tokio::join!(dl, fwd) } => res,
            () = schedule => unreachable!("never ends"),
        }
    }

    fn on_event(&self, ev: Event) {
        let id = self.id.clone();
        match ev {
            Event::Started {
                file_name,
                total,
                resumed_from,
                ..
            } => {
                if let Some(e) = self.hub.jobs.lock().expect("jobs lock").get_mut(&id) {
                    e.file_name = Some(file_name.clone());
                    e.downloaded = resumed_from;
                }
                if let Some(t) = &self.tracker
                    && let Err(e) = t.started(&file_name, total)
                {
                    if e.is::<Busy>() {
                        // The same file is running in an rdm window.
                        self.run.pause();
                    }
                    tracing::warn!(error = %e, "download list");
                }
                self.send(Outgoing::Started {
                    id,
                    file_name,
                    total,
                    resumed_from,
                    rate_limit: limit_out(self.req.rate_limit),
                });
            }
            Event::Progress(p) => {
                if let Some(e) = self.hub.jobs.lock().expect("jobs lock").get_mut(&id) {
                    e.downloaded = p.downloaded;
                }
                self.send(Outgoing::Progress {
                    id,
                    downloaded: p.downloaded,
                    total: p.total,
                    bytes_per_sec: p.bytes_per_sec,
                    connections: p.connections,
                });
            }
            Event::Finished { bytes, .. } => {
                if let Some(e) = self.hub.jobs.lock().expect("jobs lock").get_mut(&id) {
                    e.downloaded = bytes;
                }
            }
            Event::Paused { downloaded } => {
                if let Some(e) = self.hub.jobs.lock().expect("jobs lock").get_mut(&id) {
                    e.downloaded = downloaded;
                }
            }
            _ => {}
        }
    }

    /// Sends exactly one final message and updates the table.
    fn finish(mut self, result: rdm_core::Result<PathBuf>) {
        if let Some(t) = self.tracker.take() {
            t.finish(&result);
        }
        let id = self.id.clone();
        let dir = self.req.dest_dir.clone();
        let mut jobs = self.hub.jobs.lock().expect("jobs lock");
        let (downloaded, file_name) = jobs
            .get(&id)
            .map(|e| (e.downloaded, e.file_name.clone()))
            .unwrap_or_default();
        let msg = match result {
            Ok(path) => {
                jobs.remove(&id);
                Outgoing::Finished {
                    id,
                    path: path.display().to_string(),
                    bytes: downloaded,
                }
            }
            Err(Error::Cancelled) => {
                jobs.remove(&id);
                drop(jobs);
                // Queued jobs never reached the engine, which would have
                // deleted these itself.
                if let Some(name) = file_name {
                    discard(&dir, &name);
                }
                return self.send(Outgoing::Cancelled { id });
            }
            Err(Error::Paused) => {
                if let Some(e) = jobs.get_mut(&id) {
                    e.run = None;
                }
                Outgoing::Paused { id, downloaded }
            }
            Err(e) => {
                // Kept so `resume` can retry it.
                if let Some(e) = jobs.get_mut(&id) {
                    e.run = None;
                }
                Outgoing::Failed {
                    id,
                    error: e.to_string(),
                }
            }
        };
        drop(jobs);
        self.send(msg);
    }
}
