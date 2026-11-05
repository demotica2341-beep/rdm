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
    },
    /// Stops a download and keeps its partial data.
    Pause { id: String },
    /// Starts a download paused in this session again.
    Resume { id: String },
    /// Stops a download and deletes its partial data. `fileName` lets the
    /// host clean up a download paused in an earlier session.
    Cancel { id: String, file_name: Option<String> },
}

/// Host to extension.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Outgoing {
    Pong {
        version: String,
        download_dir: String,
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
