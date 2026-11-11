//! Host settings, from `host.json` in the user's config folder.
//!
//! Files go only to `downloadDir` or to a folder in `folders`. The extension
//! can add to `folders` only through the system folder window, which the user
//! answers, so a web page can never pick where a file lands.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// Overrides the config file location (used by tests).
pub const CONFIG_ENV: &str = "RDM_HOST_CONFIG";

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
    /// Other folders the user picked in the folder window, most recent
    /// first. Downloads may be saved there too.
    pub folders: Vec<PathBuf>,
}

/// How many picked folders are remembered.
const MAX_FOLDERS: usize = 8;

/// Folder paths compare equal ignoring a trailing separator, and on Windows
/// ignoring case.
pub fn same_dir(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let s = p.display().to_string();
        let s = s.trim_end_matches(['\\', '/']).to_owned();
        if cfg!(windows) { s.to_lowercase() } else { s }
    };
    norm(a) == norm(b)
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
            folders: Vec::new(),
        }
    }
}

/// `%APPDATA%\rdm\host.json` on Windows, `~/.config/rdm/host.json` on Linux.
pub fn default_path() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("rdm").join("host.json"))
}

/// The config file in use: `RDM_HOST_CONFIG` if set, else [`default_path`].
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

    /// Writes the settings atomically (temp file, then rename).
    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)
            .with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
    }

    /// The download folder first, then the other allowed folders.
    pub fn allowed_folders(&self) -> Vec<PathBuf> {
        let mut v = vec![self.download_dir.clone()];
        for f in &self.folders {
            if !v.iter().any(|x| same_dir(x, f)) {
                v.push(f.clone());
            }
        }
        v
    }

    /// The allowed folder matching `dir`, if any.
    pub fn allowed(&self, dir: &Path) -> Option<PathBuf> {
        self.allowed_folders().into_iter().find(|f| same_dir(f, dir))
    }

    /// Remembers a folder the user picked, most recent first.
    pub fn remember(&mut self, dir: &Path) {
        self.folders.retain(|f| !same_dir(f, dir));
        self.folders.insert(0, dir.to_owned());
        self.folders.truncate(MAX_FOLDERS);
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
    fn allowed_folders_and_saving() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sub").join("host.json");
        let mut c = HostConfig {
            download_dir: PathBuf::from(r"C:\Downloads"),
            ..HostConfig::default()
        };
        assert!(c.allowed(Path::new(r"C:\Downloads\")).is_some());
        assert!(c.allowed(Path::new(r"D:\Games")).is_none());
        c.remember(Path::new(r"D:\Games"));
        c.remember(Path::new(r"E:\Iso"));
        c.remember(Path::new(r"D:\Games\"));
        assert_eq!(
            c.folders,
            vec![PathBuf::from(r"D:\Games\"), PathBuf::from(r"E:\Iso")]
        );
        assert!(c.allowed(Path::new(r"D:\Games")).is_some());
        for i in 0..20 {
            c.remember(Path::new(&format!(r"F:\{i}")));
        }
        assert_eq!(c.folders.len(), MAX_FOLDERS);
        c.save_to(&p).unwrap();
        assert_eq!(HostConfig::load_from(&p).unwrap(), c);
    }

    #[test]
    fn typos_are_errors_not_silently_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("host.json");
        std::fs::write(&p, r#"{"allowPrivat": true}"#).unwrap();
        assert!(HostConfig::load_from(&p).is_err());
    }
}
