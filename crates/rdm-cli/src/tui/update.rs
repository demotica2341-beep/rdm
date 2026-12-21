//! Updates in the manager: a daily look for a newer rdm, which installs it
//! when automatic updates are on (`/update auto on`), and `/update`, which
//! installs it now.

use super::{App, Msg};
use crate::library;
use rdm_library::update::{self, CURRENT, Outcome};

/// The answer to a look for a newer version.
pub(super) struct Check {
    /// The user asked (`/update`), so say something whatever the answer.
    manual: bool,
    result: Result<Outcome, String>,
}

impl App {
    /// Looks for a newer release in the background. Automatic looks happen
    /// at most once a day and can be turned off (`"updates": false` in
    /// prefs.json); they install what they find only if automatic updates
    /// are on. `/update` always looks, and installs.
    pub(super) fn check_for_update(&mut self, manual: bool) {
        let now = library::now();
        if !manual && !update::check_due(&self.prefs, now) {
            return;
        }
        self.change_prefs(|p| p.update_checked = Some(now));
        if manual {
            self.info("Looking for a newer rdm…", &[]);
        }
        let install_it = manual || update::auto_on(&self.prefs);
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = match std::env::current_exe() {
                Ok(exe) => update::check(&exe, install_it, &mut |_| {})
                    .await
                    .map_err(|e| format!("{e:#}")),
                Err(e) => Err(format!("finding this program: {e}")),
            };
            let _ = tx.send(Msg::Update(Check { manual, result }));
        });
    }

    pub(super) fn on_update(&mut self, c: Check) {
        let auto = update::auto_on(&self.prefs);
        if let Ok(found) = &c.result {
            self.change_prefs(|p| update::remember(p, found));
        }
        match c.result {
            Ok(Outcome::Installed { version, installed }) => {
                let mut notes = vec!["Restart rdm to use it. Downloads running now carry on.".to_owned()];
                if !installed.extensions.is_empty() {
                    notes.push("The browser extension reloads itself with the new files when idle.".into());
                }
                self.ok(
                    format!("rdm {version} installed (this window is still {CURRENT})"),
                    &notes,
                );
            }
            Ok(Outcome::Available {
                version,
                from_source: true,
            }) => self.info(
                format!("rdm {version} is available (this is {CURRENT})"),
                &["This rdm was built from source: update the source and run install.cmd.".into()],
            ),
            Ok(Outcome::Available { version, .. }) => self.info(
                format!("rdm {version} is available (this is {CURRENT})"),
                &["Type /update to install it, or /update auto on to install updates by themselves.".into()],
            ),
            Ok(Outcome::UpToDate) if c.manual => self.ok(format!("rdm {CURRENT} is the latest version"), &[]),
            Err(e) if c.manual => self.error(format!("Couldn't update rdm: {e}"), &[]),
            // An automatic install the user turned on says why it failed.
            Err(e) if auto => self.error(format!("Couldn't install a newer rdm: {e}"), &[]),
            // Otherwise an automatic look that failed or found nothing
            // stays quiet.
            _ => {}
        }
    }

    /// `/update auto [on|off]`.
    pub(super) fn set_auto_update(&mut self, on: Option<bool>) {
        if let Some(on) = on {
            self.change_prefs(|p| {
                p.auto_update = Some(on);
                if on {
                    // Looks must be on for updates to be found.
                    p.updates = None;
                }
            });
        }
        if update::auto_on(&self.prefs) {
            self.info(
                "rdm installs updates by itself",
                &[
                    "It looks once a day, here and in the browser connector, and installs what it finds."
                        .into(),
                    "/update auto off goes back to asking first.".into(),
                ],
            );
        } else {
            self.info(
                "rdm tells you about updates and waits for /update",
                &["/update auto on installs them by themselves.".into()],
            );
        }
    }

    #[cfg(test)]
    pub(super) fn update_answer(manual: bool, result: Result<Outcome, String>) -> Check {
        Check { manual, result }
    }
}
