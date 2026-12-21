//! Messages between the browser extension and the host.
//!
//! Every message is a JSON object with a `type` field. Fields are camelCase.

use serde::{Deserialize, Serialize};

/// Extension to host.
#[derive(Debug, Deserialize, PartialEq)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Incoming {
    /// Asks whether the host is alive.
    Ping,
    /// Starts a download, or resumes one with the same `id` and URL.
    Download {
        id: String,
        url: String,
        /// The name the browser chose. Sanitized by the engine.
        file_name: Option<String>,
        /// The page the link was on.
        referrer: Option<String>,
        /// `name=value; name2=value2` for the URL's origin.
        cookies: Option<String>,
        user_agent: Option<String>,
        /// Speed limit for this download in bytes per second. `null` or
        /// missing means full speed (the host's own `rateLimit` still caps
        /// all downloads together).
        rate_limit: Option<u64>,
        /// Folder to save into. Must be the download folder or one the user
        /// picked in the folder window (`folders` in `pong`); missing means
        /// the download folder.
        dir: Option<String>,
    },
    /// Opens the system folder window. `default` makes the chosen folder
    /// the download folder; `pick` only adds it to the allowed folders, for
    /// one download.
    ChooseFolder { purpose: FolderPurpose },
    /// Makes one of the allowed folders the download folder.
    SetDefaultDir { dir: String },
    /// Opens the rdm download manager in a terminal window, unless one is
    /// open already.
    OpenTui,
    /// Changes the speed limit of a download. A running download changes
    /// speed at once, keeping its connections; a stopped one uses it when
    /// resumed. `null` means full speed.
    SetLimit { id: String, rate_limit: Option<u64> },
    /// Installs the newer rdm that `updateAvailable` told about.
    InstallUpdate,
    /// Stops a download and keeps its partial data.
    Pause { id: String },
    /// Starts a download paused in this session again.
    Resume { id: String },
    /// Stops a download and deletes its partial data. `fileName` lets the
    /// host clean up a download paused in an earlier session.
    Cancel { id: String, file_name: Option<String> },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum FolderPurpose {
    Default,
    Pick,
}

/// What this host supports, so the extension can tell an outdated one.
pub const FEATURES: &[&str] = &["setLimit", "folders", "openTui", "update"];

/// Host to extension.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Outgoing {
    Pong {
        version: String,
        download_dir: String,
        /// Folders allowed for `dir`, most recently chosen first. Includes
        /// the download folder.
        folders: Vec<String>,
        features: Vec<String>,
    },
    /// The folder settings changed, or the folder window closed. `chosen`
    /// is `null` when the window was cancelled.
    Folders {
        purpose: Option<FolderPurpose>,
        chosen: Option<String>,
        download_dir: String,
        folders: Vec<String>,
    },
    /// Answer to `openTui`. `alreadyOpen` when a window was open, so none
    /// was started.
    TuiOpened {
        already_open: bool,
    },
    /// Waiting for a free slot (too many downloads at once).
    Queued {
        id: String,
    },
    Started {
        id: String,
        file_name: String,
        total: Option<u64>,
        resumed_from: u64,
        /// The download's speed limit, bytes per second, or `null`.
        rate_limit: Option<u64>,
    },
    /// A newer rdm was installed. This host keeps running the old program
    /// until the browser starts it again; `extension` says whether the
    /// extension's folder was updated too.
    Updated {
        version: String,
        extension: bool,
    },
    /// A newer rdm exists. `installUpdate` installs it.
    UpdateAvailable {
        version: String,
    },
    /// The speed limit of a download changed.
    Limit {
        id: String,
        rate_limit: Option<u64>,
    },
    Progress {
        id: String,
        downloaded: u64,
        total: Option<u64>,
        bytes_per_sec: f64,
        connections: usize,
    },
    Paused {
        id: String,
        downloaded: u64,
    },
    Cancelled {
        id: String,
    },
    Finished {
        id: String,
        path: String,
        bytes: u64,
    },
    Failed {
        id: String,
        error: String,
    },
    /// A message the host could not act on.
    Error {
        id: Option<String>,
        message: String,
    },
}

impl Outgoing {
    /// The download this is news of: a message that says what state it is
    /// in now, whatever was said before.
    pub fn news_of(&self) -> Option<&str> {
        match self {
            Self::Queued { id }
            | Self::Started { id, .. }
            | Self::Paused { id, .. }
            | Self::Cancelled { id }
            | Self::Finished { id, .. }
            | Self::Failed { id, .. } => Some(id),
            _ => None,
        }
    }
}

/// IDs come from the extension and end up in logs; keep them boring.
pub fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_download() {
        let m: Incoming = serde_json::from_str(
            r#"{"type":"download","id":"a1","url":"https://x/y","fileName":"y.zip","cookies":"s=1"}"#,
        )
        .unwrap();
        assert_eq!(
            m,
            Incoming::Download {
                id: "a1".into(),
                url: "https://x/y".into(),
                file_name: Some("y.zip".into()),
                referrer: None,
                cookies: Some("s=1".into()),
                user_agent: None,
                rate_limit: None,
                dir: None,
            }
        );
    }

    #[test]
    fn parses_folder_and_window_messages() {
        let m: Incoming = serde_json::from_str(r#"{"type":"chooseFolder","purpose":"pick"}"#).unwrap();
        assert_eq!(
            m,
            Incoming::ChooseFolder {
                purpose: FolderPurpose::Pick
            }
        );
        let m: Incoming = serde_json::from_str(r#"{"type":"setDefaultDir","dir":"D:\\dl"}"#).unwrap();
        assert_eq!(m, Incoming::SetDefaultDir { dir: "D:\\dl".into() });
        let m: Incoming = serde_json::from_str(r#"{"type":"openTui"}"#).unwrap();
        assert_eq!(m, Incoming::OpenTui);
        assert!(serde_json::from_str::<Incoming>(r#"{"type":"chooseFolder","purpose":"x"}"#).is_err());
    }

    #[test]
    fn parses_speed_limits() {
        let m: Incoming =
            serde_json::from_str(r#"{"type":"download","id":"a","url":"https://x/y","rateLimit":2097152}"#)
                .unwrap();
        assert!(matches!(
            m,
            Incoming::Download {
                rate_limit: Some(2097152),
                ..
            }
        ));
        let m: Incoming = serde_json::from_str(r#"{"type":"setLimit","id":"a","rateLimit":null}"#).unwrap();
        assert_eq!(
            m,
            Incoming::SetLimit {
                id: "a".into(),
                rate_limit: None
            }
        );
    }

    #[test]
    fn rejects_unknown_fields_and_types() {
        assert!(serde_json::from_str::<Incoming>(r#"{"type":"pause","id":"a","x":1}"#).is_err());
        assert!(serde_json::from_str::<Incoming>(r#"{"type":"format"}"#).is_err());
        assert!(serde_json::from_str::<Incoming>(r#"{"id":"a"}"#).is_err());
    }

    #[test]
    fn serializes_camel_case() {
        let s = serde_json::to_string(&Outgoing::Progress {
            id: "a".into(),
            downloaded: 1,
            total: None,
            bytes_per_sec: 2.0,
            connections: 3,
        })
        .unwrap();
        assert_eq!(
            s,
            r#"{"type":"progress","id":"a","downloaded":1,"total":null,"bytesPerSec":2.0,"connections":3}"#
        );
    }

    #[test]
    fn ids() {
        assert!(valid_id("dl-123_A"));
        assert!(!valid_id(""));
        assert!(!valid_id("a/b"));
        assert!(!valid_id(&"a".repeat(65)));
    }
}
