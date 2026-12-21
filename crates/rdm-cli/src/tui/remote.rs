//! Downloads the browser extension's host or the background service runs:
//! asking it to pause, resume, delete or change their speed.
//!
//! It looks for these requests about twice a second (see
//! [`crate::library::Control`]) and acts on them the same way as on a click
//! in the browser popup, so the popup stays in step.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::App;
use crate::library::{Control, Source, Status};

/// How long to wait for the browser's host to pick up a resume request
/// before resuming in this window instead.
const HANDOFF_WAIT: Duration = Duration::from_millis(1500);
/// How long it gets to actually start once it took the request.
const HANDOFF_START: Duration = Duration::from_secs(4);

/// A resume request left for the browser's host.
pub(super) struct Handoff {
    pub(super) until: Instant,
    /// The request's file. Gone once the host took it.
    file: PathBuf,
    taken: bool,
}

impl App {
    /// Whether the browser's host is running this download right now.
    pub(super) fn in_browser(&self, id: u64) -> bool {
        self.item(id)
            .is_some_and(|i| i.elsewhere && i.entry.source == Source::Browser)
    }

    /// Whether the background service is running this download from the
    /// queue right now.
    pub(super) fn in_service(&self, id: u64) -> bool {
        self.item(id)
            .is_some_and(|i| i.elsewhere && i.entry.service && i.entry.queue.is_some())
    }

    /// Whether the program running this download takes requests.
    pub(super) fn takes_requests(&self, id: u64) -> bool {
        self.in_browser(id) || self.in_service(id)
    }

    /// Leaves a request for whichever program runs that download, and says
    /// so.
    pub(super) fn ask(&mut self, c: Control, verb: &str) {
        let id = c.id();
        let name = self.name(id);
        let who = if self.in_service(id) { "service" } else { "browser" };
        match self.lib.send_control(&c) {
            Ok(_) => self.info(format!("#{id} Asked the {who} to {verb} {name}"), &[]),
            Err(e) => self.error(format!("Couldn't reach the {who}'s rdm: {e:#}"), &[]),
        }
    }

    /// `/resume`. A paused browser download is offered to the browser's
    /// host first: it still has the login cookies the browser sent, which
    /// are never saved to disk, so it can resume files behind a login that
    /// this window can't. If no host answers, it resumes here.
    pub(super) fn resume(&mut self, id: u64) {
        let from_browser = self
            .item(id)
            .is_some_and(|i| i.entry.source == Source::Browser && !i.elsewhere && i.status != Status::Done);
        if from_browser
            && !self.running.contains_key(&id)
            && !self.handoffs.contains_key(&id)
            && let Ok(file) = self.lib.send_control(&Control::Resume { id })
        {
            self.handoffs.insert(
                id,
                Handoff {
                    until: Instant::now() + HANDOFF_WAIT,
                    file,
                    taken: false,
                },
            );
            return;
        }
        self.start(id, None);
    }

    /// Follows up on resume requests left for the browser's host.
    pub(super) fn check_handoffs(&mut self) {
        if self.handoffs.is_empty() {
            return;
        }
        let now = Instant::now();
        let ids: Vec<u64> = self.handoffs.keys().copied().collect();
        for id in ids {
            if self.lib.is_running(id) {
                self.handoffs.remove(&id);
                let name = self.name(id);
                self.info(
                    format!("#{id} {name} resumed in the browser"),
                    &["It uses your login there, if the site needs one.".into()],
                );
                self.reload();
                continue;
            }
            let h = self.handoffs.get_mut(&id).expect("listed above");
            if now < h.until {
                continue;
            }
            // Withdrawing the request tells us whether the host took it.
            if !h.taken && std::fs::remove_file(&h.file).is_err() {
                h.taken = true;
                h.until = now + HANDOFF_START;
                continue;
            }
            // Nobody took it (no browser open), or the host couldn't start
            // it: resume in this window.
            self.handoffs.remove(&id);
            self.start(id, None);
        }
    }
}
