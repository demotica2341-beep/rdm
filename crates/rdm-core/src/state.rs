//! The resume state file (`name.part.rdm`), saved atomically.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::plan::{ByteRange, covers_exactly};

/// Version 2 stopped storing URLs in the clear (they may hold tokens).
pub const STATE_VERSION: u32 = 2;

/// Everything needed to resume a download safely.
///
/// URLs are not stored as given: signed links carry credentials in the
/// query string, and the state file sits in a user-visible folder. The
/// request URL is kept only as a SHA-256 identity, plus redacted copies for
/// people inspecting the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub version: u32,
    /// [`url_id`] of the URL the user asked for. Decides whether a state
    /// file belongs to a request.
    pub url_id: String,
    /// The requested URL without userinfo or query. Informational only.
    pub url: String,
    /// The URL after redirects, redacted the same way. Informational only.
    pub final_url: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub total_size: u64,
    pub file_name: String,
    pub segments: Vec<SegmentState>,
}

/// One segment: bytes `[start, start + done)` are on disk and synced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentState {
    pub start: u64,
    pub end: u64,
    pub done: u64,
}

impl State {
    pub fn downloaded(&self) -> u64 {
        self.segments.iter().map(|s| s.done).sum()
    }

    /// Structural sanity: right version, segments tile `[0, total)`, and no
    /// segment claims more bytes than it holds.
    pub fn is_valid(&self) -> bool {
        let ranges: Vec<_> = self
            .segments
            .iter()
            .map(|s| ByteRange::new(s.start.min(s.end), s.end))
            .collect();
        self.version == STATE_VERSION
            && self
                .segments
                .iter()
                .all(|s| s.start < s.end && s.done <= s.end - s.start)
            && covers_exactly(&ranges, self.total_size)
    }

    /// Loads a state file. A missing, unreadable, or inconsistent file gives
    /// `None`, and the caller starts fresh rather than guessing.
    pub fn load(path: &Path) -> Option<State> {
        Self::parse(&fs::read(path).ok()?)
    }

    /// Like [`State::load`], but a file that is there and can't be read
    /// right now is an error. Taking it for a damaged one would throw the
    /// partial download away.
    pub fn try_load(path: &Path) -> std::io::Result<Option<State>> {
        Ok(crate::files::read(path)?.and_then(|b| Self::parse(&b)))
    }

    fn parse(bytes: &[u8]) -> Option<State> {
        let state: State = serde_json::from_slice(bytes).ok()?;
        state.is_valid().then_some(state)
    }

    /// Writes to a temp file, syncs it, then renames over the old state, so a
    /// crash leaves either the old or the new file, never half of one.
    pub fn save_atomic(&self, path: &Path) -> std::io::Result<()> {
        let tmp = tmp_path(path);
        let json = serde_json::to_vec(self).map_err(std::io::Error::other)?;
        {
            let mut f = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&tmp)?;
            f.write_all(&json)?;
            f.sync_all()?;
        }
        fs::rename(&tmp, path)?;
        crate::sink::sync_dir(path.parent());
        Ok(())
    }

    /// Deletes the state file and any leftover temp file.
    pub fn remove(path: &Path) {
        let _ = fs::remove_file(path);
        let _ = fs::remove_file(tmp_path(path));
    }
}

/// A stable identity for a request URL that does not reveal it.
pub fn url_id(url: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(url.as_bytes()))
}

/// `name.part` → `name.part.rdm`
pub fn state_path(part: &Path) -> PathBuf {
    let mut s = part.as_os_str().to_owned();
    s.push(".rdm");
    PathBuf::from(s)
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".tmp");
    PathBuf::from(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> State {
        State {
            version: STATE_VERSION,
            url_id: url_id("http://x/f"),
            url: "http://x/f".into(),
            final_url: "http://x/f".into(),
            etag: Some("\"e\"".into()),
            last_modified: None,
            total_size: 100,
            file_name: "f".into(),
            segments: vec![
                SegmentState {
                    start: 0,
                    end: 50,
                    done: 10,
                },
                SegmentState {
                    start: 50,
                    end: 100,
                    done: 50,
                },
            ],
        }
    }

    #[test]
    fn roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f.part.rdm");
        sample().save_atomic(&p).unwrap();
        assert_eq!(State::load(&p), Some(sample()));
        let mut s = sample();
        s.segments[0].done = 20;
        s.save_atomic(&p).unwrap();
        assert_eq!(State::load(&p).unwrap().downloaded(), 70);
    }

    #[test]
    fn rejects_corrupt_or_inconsistent() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f.part.rdm");
        assert_eq!(State::load(&p), None);
        fs::write(&p, b"{\"version\":1,\"url\":").unwrap();
        assert_eq!(State::load(&p), None);

        let mut gap = sample();
        gap.segments[1].start = 60;
        gap.save_atomic(&p).unwrap();
        assert_eq!(State::load(&p), None);

        let mut over = sample();
        over.segments[0].done = 51;
        over.save_atomic(&p).unwrap();
        assert_eq!(State::load(&p), None);

        let mut ver = sample();
        ver.version = 99;
        ver.save_atomic(&p).unwrap();
        assert_eq!(State::load(&p), None);
    }
}
