//! How many downloads run at once, the queue of those waiting, and changing
//! the speed of one download.

use super::{Again, App};
use crate::human;
use crate::library::Control;

/// Downloads the manager runs at once unless `/max` says otherwise. Each
/// one opens several connections, so starting twenty together mostly makes
/// them all slow.
pub(super) const DEFAULT_MAX_ACTIVE: usize = 3;

impl App {
    fn has_room(&self) -> bool {
        self.max_active == 0 || self.running.len() < self.max_active
    }

    pub(super) fn is_queued(&self, id: u64) -> bool {
        self.queue.iter().any(|(q, _)| *q == id)
    }

    /// Called when a download is about to start. If every slot is taken it
    /// goes into the queue instead, and this returns true.
    pub(super) fn must_wait(&mut self, id: u64, new_url: &Option<String>) -> bool {
        if self.has_room() {
            return false;
        }
        if !self.is_queued(id) {
            self.queue.push_back((id, new_url.clone()));
            let name = self.name(id);
            self.info(
                format!("#{id} {name} is waiting for a free slot"),
                &[format!(
                    "{} run at once. /max changes that; /pause {id} takes it out of the queue.",
                    self.max_active
                )],
            );
        }
        true
    }

    /// Takes a download out of the queue. Returns whether it was in it.
    pub(super) fn unqueue(&mut self, id: u64) -> bool {
        let before = self.queue.len();
        self.queue.retain(|(q, _)| *q != id);
        self.queue.len() != before
    }

    /// Starts waiting downloads while there is room.
    pub(super) fn start_queued(&mut self) {
        if self.quitting.is_some() {
            return;
        }
        while self.has_room() {
            let Some((id, url)) = self.queue.pop_front() else {
                return;
            };
            // It may have been deleted, or started elsewhere, meanwhile;
            // `start` says so and the loop moves on to the next.
            if self.item(id).is_some() && !self.running.contains_key(&id) {
                self.start(id, url);
            }
        }
    }

    pub(super) fn set_max(&mut self, n: Option<String>) -> Result<(), String> {
        if let Some(n) = n {
            self.max_active = match n.to_ascii_lowercase().as_str() {
                "off" | "none" | "0" => 0,
                n => n
                    .parse()
                    .ok()
                    .filter(|n| (1..=32).contains(n))
                    .ok_or("Give a number from 1 to 32, or off for no limit")?,
            };
            self.save_prefs();
        }
        let text = match self.max_active {
            0 => "Downloads run all at once (no limit)".to_owned(),
            1 => "Downloads run one at a time".to_owned(),
            n => format!("Up to {n} downloads run at once; the rest wait their turn"),
        };
        self.info(text, &[]);
        self.start_queued();
        Ok(())
    }

    /// `/limit 3 2M`: the speed of one download, applied now.
    pub(super) fn set_limit_one(&mut self, id: u64, rate: &str) -> Result<(), String> {
        let limit = match rate.to_ascii_lowercase().as_str() {
            "off" | "none" | "full" | "0" => None,
            _ => Some(crate::parse_rate(rate)?.get()),
        };
        let shown = limit
            .map(|b| format!("{}/s", human(b as f64)))
            .unwrap_or_else(|| "full speed".into());
        let name = self.name(id);
        if self.in_browser(id) {
            self.ask_browser(Control::SetLimit { id, limit }, &format!("set {shown} for"));
            return Ok(());
        }
        if self.item(id).is_some_and(|i| i.elsewhere) {
            return Err(format!(
                "#{id} {name} is running in another rdm window. Change it there."
            ));
        }
        self.lib
            .update(|l| {
                if let Some(e) = l.get_mut(id) {
                    e.options.limit = limit;
                }
            })
            .map_err(|e| format!("Can't save the download list: {e:#}"))?;
        let mut details = Vec::new();
        if let Some(r) = self.running.get_mut(&id) {
            // The engine fixes a job's limit when it starts: pause, and
            // `on_done` starts it again at once from the saved progress.
            r.again = Some(Again::Same);
            r.pausing = true;
            r.control.pause();
            details.push("It reconnects for a moment and carries on at the new speed.".to_owned());
        }
        self.ok(format!("#{id} {name}: {shown}"), &details);
        self.reload();
        Ok(())
    }
}
