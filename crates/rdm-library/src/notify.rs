//! Desktop notifications when a download ends.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rdm_core::Error;

/// The text of one notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub title: String,
    pub body: String,
}

/// Shows notifications. [`system`] is the real one.
#[derive(Clone)]
pub struct Notifier(pub Arc<dyn Fn(Note) + Send + Sync>);

impl std::fmt::Debug for Notifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Notifier")
    }
}

/// What to say about a download that ended, if anything: a pause or a
/// deletion is the user's own doing.
pub fn note(name: &str, result: &rdm_core::Result<PathBuf>) -> Option<Note> {
    let (title, body) = match result {
        Ok(_) => ("Download finished", name.to_owned()),
        Err(Error::Paused | Error::Cancelled) => return None,
        Err(Error::LinkExpired(_)) => (
            "Download link expired",
            format!("{name}\nIt needs a new link. Your progress is kept."),
        ),
        Err(e) => ("Download failed", format!("{name}\n{e}")),
    };
    Some(Note {
        title: title.to_owned(),
        body,
    })
}

static PENDING: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

/// Shows notifications on the desktop, each from a thread of its own.
/// Without a desktop (a server, a container) nothing happens.
pub fn system() -> Notifier {
    Notifier(Arc::new(|n: Note| {
        let t = std::thread::spawn(move || show(&n));
        let mut pending = PENDING.lock().expect("notification lock");
        pending.retain(|t| !t.is_finished());
        pending.push(t);
    }))
}

/// Waits briefly for notifications on their way, before the program exits.
pub fn flush() {
    let until = Instant::now() + Duration::from_secs(2);
    let pending = std::mem::take(&mut *PENDING.lock().expect("notification lock"));
    while pending.iter().any(|t| !t.is_finished()) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn show(n: &Note) {
    let mut t = notify_rust::Notification::new();
    t.summary(&n.title).body(&n.body).appname("rdm");
    #[cfg(windows)]
    if let Some(id) = app_id() {
        t.app_id(id);
    }
    // No notification service is not worth an error.
    let _ = t.show();
}

/// Windows shows a notification under the name registered for its app ID,
/// and drops those with an unknown ID.
#[cfg(windows)]
fn app_id() -> Option<&'static str> {
    const ID: &str = "rdm.DownloadManager";
    let (key, _) = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .create_subkey(format!(r"Software\Classes\AppUserModelId\{ID}"))
        .ok()?;
    key.set_value("DisplayName", &"rdm").ok()?;
    Some(ID)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_endings_the_user_did_not_cause_are_announced() {
        assert_eq!(note("a.iso", &Ok("x".into())).unwrap().title, "Download finished");
        assert!(note("a.iso", &Err(Error::Paused)).is_none());
        assert!(note("a.iso", &Err(Error::Cancelled)).is_none());
        let n = note("a.iso", &Err(Error::Internal("disk on fire".into()))).unwrap();
        assert_eq!(n.title, "Download failed");
        assert!(n.body.starts_with("a.iso\n") && n.body.contains("disk on fire"));
    }
}
