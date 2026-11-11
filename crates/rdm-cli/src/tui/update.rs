//! "A newer rdm is available" in the manager.

use super::{App, Msg};
use crate::library;

/// One day between automatic looks.
const EVERY: u64 = 24 * 60 * 60;

/// The answer to a look for a newer version.
pub(super) struct Check {
    /// The user asked (`/update`), so say something whatever the answer.
    manual: bool,
    /// The newer version, or `None` when this one is the latest.
    result: Result<Option<String>, String>,
}

impl App {
    /// Looks for a newer release in the background. Automatic looks happen
    /// at most once a day and can be turned off (`"updates": false` in
    /// prefs.json); `/update` always looks.
    pub(super) fn check_for_update(&mut self, manual: bool) {
        let now = library::now();
        if !manual {
            let recently = self
                .prefs
                .update_checked
                .is_some_and(|t| now.saturating_sub(t) < EVERY);
            if self.prefs.updates == Some(false) || recently {
                return;
            }
        }
        self.prefs.update_checked = Some(now);
        let _ = self.lib.save_prefs(&self.prefs);
        if manual {
            self.info("Looking for a newer rdm…", &[]);
        }
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = crate::update::newer_version().await.map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::Update(Check { manual, result }));
        });
    }

    pub(super) fn on_update(&mut self, c: Check) {
        let current = env!("CARGO_PKG_VERSION");
        match c.result {
            Ok(Some(v)) => self.info(
                format!("rdm {v} is available (this is {current})"),
                &["Close this window and run: rdm update".into()],
            ),
            Ok(None) if c.manual => self.ok(format!("rdm {current} is the latest version"), &[]),
            Err(e) if c.manual => self.error(format!("Couldn't check for updates: {e}"), &[]),
            // An automatic look that failed or found nothing stays quiet.
            _ => {}
        }
    }

    #[cfg(test)]
    pub(super) fn update_answer(manual: bool, result: Result<Option<String>, String>) -> Check {
        Check { manual, result }
    }
}
