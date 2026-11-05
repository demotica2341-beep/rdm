//! Host settings, from `host.json` in the user's config folder.
//!
//! The browser never chooses where files go: only this file does.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// Overrides the config file location (used by tests).
pub const CONFIG_ENV: &str = "IDM_HOST_CONFIG";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct HostConfig {
    /// Where every download is saved.
    pub download_dir: PathBuf,
    pub connections: usize,
    pub max_connections: usize,
    /// Downloads running at once; more wait in a queue.
    pub max_jobs: usize,
    /// Bytes per second across all downloads. `null` for no limit.
    pub rate_limit: Option<u32>,
    /// Allow loopback and private-network addresses. Off by default: a web
    /// page can start a download, so it must not reach your LAN through us.
    pub allow_private: bool,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            download_dir: dirs::download_dir()
                .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
                .unwrap_or_else(|| PathBuf::from("Downloads")),
            connections: 8,
            max_connections: 16,
            max_jobs: 3,
            rate_limit: None,
            allow_private: false,
        }
    }
}

/// `%APPDATA%\idm\host.json` on Windows, `~/.config/idm/host.json` on Linux.
pub fn default_path() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("idm").join("host.json"))
}

/// The config file in use: `IDM_HOST_CONFIG` if set, else [`default_path`].
pub fn path() -> Option<PathBuf> {
    std::env::var_os(CONFIG_ENV)
        .map(PathBuf::from)
        .or_else(default_path)
}

impl HostConfig {
    /// Reads the config, or returns defaults if the file does not exist.
    pub fn load_from(path: &Path) -> Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).with_context(|| format!("reading {}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    pub fn load() -> Result<Self> {
        match path() {
            Some(p) => Self::load_from(&p),
            None => Ok(Self::default()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_defaults_and_partial_file_fills_in() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("host.json");
        assert_eq!(HostConfig::load_from(&p).unwrap(), HostConfig::default());
        std::fs::write(&p, r#"{"maxJobs": 1, "downloadDir": "D:/dl"}"#).unwrap();
        let c = HostConfig::load_from(&p).unwrap();
        assert_eq!(c.max_jobs, 1);
        assert_eq!(c.download_dir, PathBuf::from("D:/dl"));
        assert!(!c.allow_private);
    }

    #[test]
    fn typos_are_errors_not_silently_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("host.json");
        std::fs::write(&p, r#"{"allowPrivat": true}"#).unwrap();
        assert!(HostConfig::load_from(&p).is_err());
    }
}
