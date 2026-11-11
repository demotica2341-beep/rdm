//! Offering a download link the user copied.
//!
//! A background thread looks at the clipboard about once a second. When it
//! holds a web link the manager hasn't seen, the prompt offers it and Tab
//! puts it on the line. Nothing is downloaded until the user presses Enter.
//! `/clipboard off` stops the thread from reading the clipboard at all.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;

use super::command::is_web_url;
use super::{App, Msg};
use crate::library::Status;

/// Longest link taken from the clipboard. Anything longer isn't a link
/// someone copied from a download button.
const MAX_LINK: usize = 4096;

/// Starts the clipboard thread. It ends when `stop` is set, and reads the
/// clipboard only while `enabled` is set.
pub(super) fn watch(tx: UnboundedSender<Msg>, stop: Arc<AtomicBool>, enabled: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let Ok(mut clipboard) = arboard::Clipboard::new() else {
            return; // no clipboard here (a server, a bare console)
        };
        let mut last = String::new();
        while !stop.load(Ordering::Relaxed) {
            if enabled.load(Ordering::Relaxed)
                && let Ok(text) = clipboard.get_text()
            {
                let text = text.trim();
                if text != last {
                    last = text.to_owned();
                    if text.len() <= MAX_LINK
                        && is_web_url(text)
                        && tx.send(Msg::Clipboard(last.clone())).is_err()
                    {
                        return;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(700));
        }
    });
}

impl App {
    pub(super) fn on_clipboard(&mut self, url: String) {
        if !self.clip_on.load(Ordering::Relaxed)
            || self.offered.contains(&url)
            || self.items.iter().any(|i| i.entry.url == url)
        {
            return;
        }
        self.offered.insert(url.clone());
        self.offer = Some(url);
    }

    /// The download a copied link would most likely continue: the only one
    /// whose link has expired.
    pub(super) fn offer_target(&self) -> Option<u64> {
        let mut expired = self.items.iter().filter(|i| i.status == Status::LinkExpired);
        match (expired.next(), expired.next()) {
            (Some(i), None) => Some(i.entry.id),
            _ => None,
        }
    }

    /// Tab: puts the offered link on the line, as a download or, when one
    /// download is waiting for a new link, as `/link` for it.
    pub(super) fn accept_offer(&mut self) {
        let Some(url) = self.offer.take() else { return };
        let line = match self.offer_target() {
            Some(id) => format!("/link {id} {url}"),
            None => url,
        };
        self.composer.paste(&line);
    }

    pub(super) fn set_clipboard(&mut self, on: Option<bool>) {
        if let Some(on) = on {
            self.clip_on.store(on, Ordering::Relaxed);
            self.prefs.clipboard = Some(on);
            if !on {
                self.offer = None;
            }
            self.save_prefs();
        }
        if self.clip_on.load(Ordering::Relaxed) {
            self.info(
                "Copied download links are offered in the prompt (Tab takes one)",
                &["/clipboard off stops rdm from looking at the clipboard.".into()],
            );
        } else {
            self.info(
                "rdm doesn't look at the clipboard",
                &["/clipboard on turns it back on.".into()],
            );
        }
    }
}
