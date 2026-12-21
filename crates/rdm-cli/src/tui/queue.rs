//! How many downloads run at once, the queue of those waiting (saved with
//! the download list, see [`rdm_library::queue`]), the schedule, and changing
//! the speed of one download.

use super::App;
use crate::human;
use crate::library::queue::Place;
use crate::library::schedule::{self, Action, Rule};
use crate::library::{Control, Status};

/// Downloads the manager runs at once unless `/max` says otherwise. Each
/// one opens several connections, so starting twenty together mostly makes
/// them all slow.
pub(crate) const DEFAULT_MAX_ACTIVE: usize = 3;

impl App {
    fn has_room(&self) -> bool {
        self.max_active == 0 || self.running.len() < self.max_active
    }

    /// Whether a download has its place in the queue but isn't running.
    pub(super) fn is_queued(&self, id: u64) -> bool {
        !self.running.contains_key(&id)
            && self
                .item(id)
                .is_some_and(|i| i.entry.queue.is_some() && !i.elsewhere && i.status != Status::Done)
    }

    /// Waiting downloads, in the order they will start.
    pub(super) fn waiting(&self) -> Vec<u64> {
        let mut v: Vec<(i64, u64)> = self
            .items
            .iter()
            .filter(|i| self.is_queued(i.entry.id))
            .filter_map(|i| i.entry.queue.map(|q| (q, i.entry.id)))
            .collect();
        v.sort_unstable();
        v.into_iter().map(|(_, id)| id).collect()
    }

    /// Gives a download its place in the queue, with a new link if given.
    pub(super) fn enqueue(&mut self, id: u64, new_url: Option<&str>) -> bool {
        let saved = self.lib.update(|l| {
            if let (Some(url), Some(e)) = (new_url, l.get_mut(id)) {
                e.url = url.to_owned();
            }
            l.enqueue(id);
        });
        if let Err(e) = saved {
            self.error(format!("Can't save the download list: {e:#}"), &[]);
            return false;
        }
        self.reload();
        true
    }

    /// Called when a download with a place in the queue is about to start.
    /// If it has to wait (no free slot, or the schedule), says so and
    /// returns true.
    pub(super) fn must_wait(&mut self, id: u64) -> bool {
        let name = self.name(id);
        if self.held {
            self.info(
                format!("#{id} {name} is waiting for the schedule"),
                &["/schedule shows when downloads run, /schedule off removes it.".into()],
            );
            return true;
        }
        if self.has_room() {
            return false;
        }
        self.info(
            format!("#{id} {name} is waiting for a free slot"),
            &[format!(
                "{} run at once. /max changes that; /move {id} top puts it first; /pause {id} takes it out.",
                self.max_active
            )],
        );
        true
    }

    /// Takes a waiting download out of the queue. Returns whether it was
    /// waiting.
    pub(super) fn unqueue(&mut self, id: u64) -> bool {
        if !self.is_queued(id) {
            return false;
        }
        let was = self.lib.update(|l| l.dequeue(id)).unwrap_or(false);
        self.reload();
        was
    }

    /// Starts waiting downloads while there is room. With several windows
    /// open, only the one marked as the open manager does.
    pub(super) fn start_queued(&mut self) {
        if self.quitting.is_some() || self.held || self.uses_service() {
            return;
        }
        let waiting = self.waiting();
        if waiting.is_empty() {
            return;
        }
        if self._open.is_none() {
            // The window that had the queue may have closed.
            self._open = self.lib.claim_tui().ok().flatten();
            if self._open.is_none() {
                return;
            }
        }
        for id in waiting {
            if !self.has_room() {
                return;
            }
            self.start(id, None);
        }
    }

    /// At the start: goes on with what was running or waiting when rdm was
    /// last closed.
    pub(super) fn resume_queue(&mut self) {
        let n = self.waiting().len();
        if n == 0 || self.uses_service() {
            return;
        }
        self.info(
            format!("Going on with {n} download(s) from last time"),
            &["/pause all stops them.".into()],
        );
        self.start_queued();
    }

    /// `/move 3 top`.
    pub(super) fn move_to(&mut self, id: u64, place: Place) -> Result<(), String> {
        let waiting = self.waiting();
        let at = self
            .lib
            .update(|l| l.move_in_queue(id, place, &waiting))
            .map_err(|e| format!("Can't save the download list: {e:#}"))?;
        let name = self.name(id);
        match at {
            Some(n) => self.ok(
                format!("#{id} {name} is number {n} of {} waiting", waiting.len()),
                &[],
            ),
            None => return Err(format!("#{id} {name} isn't waiting in the queue")),
        }
        self.reload();
        Ok(())
    }

    /// Follows the schedule: pauses or continues downloads and sets the
    /// limit for all of them together. The background service does this
    /// for its own downloads.
    pub(super) fn follow_schedule(&mut self) {
        let now = schedule::now(&self.schedule);
        if now.limit != self.schedule_limit {
            self.schedule_limit = now.limit;
            self.dl
                .set_global_rate_limit(now.limit.and_then(std::num::NonZeroU32::new));
        }
        if now.hold == self.held {
            return;
        }
        self.held = now.hold;
        if self.held {
            let mut n = 0;
            for r in self.running.values_mut().filter(|r| !r.pausing) {
                r.pausing = true;
                r.for_now = true;
                r.control.pause();
                n += 1;
            }
            if n > 0 {
                self.info(
                    format!("The schedule pauses {n} download(s)"),
                    &["They go on by themselves. /schedule shows when.".into()],
                );
            }
        } else {
            if !self.waiting().is_empty() && !self.uses_service() {
                self.info("The schedule lets downloads run again", &[]);
            }
            self.start_queued();
        }
    }

    /// `/schedule`, with rules to add or remove.
    pub(super) fn set_schedule(&mut self, change: ScheduleChange) -> Result<(), String> {
        let mut rules = self.lib.prefs().schedule;
        match change {
            ScheduleChange::Show => {}
            ScheduleChange::Clear => rules.clear(),
            ScheduleChange::Add(r) => rules.push(r),
            ScheduleChange::Remove(n) => {
                if n == 0 || n > rules.len() {
                    return Err(format!("There is no rule {n}. /schedule lists them."));
                }
                rules.remove(n - 1);
            }
        }
        self.change_prefs(|p| p.schedule = rules.clone());
        self.schedule = rules;
        if self.schedule.is_empty() {
            self.info(
                "No schedule: downloads run at any time",
                &[
                    "/schedule run 23:00-07:00  download only at night".into(),
                    "/schedule pause 09:00-17:00 weekdays  not during work".into(),
                    "/schedule limit 1M 18:00-22:00  slower in the evening".into(),
                ],
            );
        } else {
            let mut lines: Vec<String> = self
                .schedule
                .iter()
                .enumerate()
                .map(|(i, r)| format!("{}. {r}", i + 1))
                .collect();
            lines.push("/schedule remove 1 takes one out, /schedule off all.".into());
            if !self.uses_service() {
                lines.push(
                    "It applies while rdm or the browser is open; /service on makes it work with both closed."
                        .into(),
                );
            }
            self.info("Schedule", &lines);
        }
        self.follow_schedule();
        Ok(())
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
        if self.takes_requests(id) {
            self.ask(Control::SetLimit { id, limit }, &format!("set {shown} for"));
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
        // A running download changes speed at once, connections and all;
        // a stopped one uses the new limit when it is resumed.
        if let Some(r) = self.running.get(&id) {
            r.control
                .set_rate_limit(limit.and_then(std::num::NonZeroU32::new));
        }
        self.ok(format!("#{id} {name}: {shown}"), &[]);
        self.reload();
        Ok(())
    }
}

/// What `/schedule` was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleChange {
    Show,
    Clear,
    Add(Rule),
    /// Counted from 1.
    Remove(usize),
}

impl ScheduleChange {
    pub fn parse(s: &str) -> Result<Self, String> {
        let (word, rest) = s.split_once(char::is_whitespace).unwrap_or((s, ""));
        let rest = rest.trim();
        let add = |a, when: &str| Rule::parse(a, when).map(Self::Add);
        match word.to_ascii_lowercase().as_str() {
            "" => Ok(Self::Show),
            "off" | "clear" | "none" => Ok(Self::Clear),
            "remove" | "delete" => rest
                .parse()
                .map(Self::Remove)
                .map_err(|_| "Which rule? E.g. /schedule remove 1".into()),
            "run" | "only" => add(Action::Run, rest),
            "pause" | "stop" => add(Action::Pause, rest),
            "limit" => {
                let (rate, when) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                add(Action::Limit(crate::parse_rate(rate)?.get()), when)
            }
            _ => Err("Usage: /schedule run|pause 23:00-07:00 [days], /schedule limit 1M 09:00-17:00 [days], /schedule off".into()),
        }
    }
}
