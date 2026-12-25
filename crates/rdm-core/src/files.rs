//! Reading and replacing small files that other programs may be using.
//!
//! A virus scanner, a backup or an indexer can hold a file open for a
//! moment, and Windows then refuses to read or replace it. Such a file must
//! never be taken for a missing one: the next save would overwrite what it
//! holds.

use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;

const TRIES: u32 = 10;
const PAUSE: Duration = Duration::from_millis(40);

fn patiently<T>(mut f: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut tries = 1;
    loop {
        match f() {
            Err(e) if e.kind() != io::ErrorKind::NotFound && tries < TRIES => {
                tries += 1;
                std::thread::sleep(PAUSE);
            }
            r => return r,
        }
    }
}

/// The file's contents, or `None` if there is no such file. A file that is
/// there but can't be read, even after a moment, is an error.
pub fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match patiently(|| std::fs::read(path)) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Writes `bytes` to `tmp`, flushes them to the disk, then renames it over
/// `path`. A crash or power cut leaves the old file or the new one, never
/// an empty or half-written one.
pub fn replace(path: &Path, tmp: &Path, bytes: &[u8]) -> io::Result<()> {
    patiently(|| {
        let mut f = std::fs::File::create(tmp)?;
        f.write_all(bytes)?;
        f.sync_all()
    })?;
    patiently(|| std::fs::rename(tmp, path))?;
    crate::sink::sync_dir(path.parent());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_is_not_the_same_as_unreadable() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.json");
        assert!(read(&p).unwrap().is_none());
        replace(&p, &d.path().join("a.tmp"), b"one").unwrap();
        replace(&p, &d.path().join("a.tmp"), b"two").unwrap();
        assert_eq!(read(&p).unwrap().unwrap(), b"two");
        assert!(!d.path().join("a.tmp").exists());
        // A folder in its place stands for a file that can't be read.
        assert!(read(d.path()).is_err());
    }

    /// Another program holds the file for a moment.
    #[cfg(windows)]
    #[test]
    fn a_file_in_use_is_waited_for() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.json");
        std::fs::write(&p, b"kept").unwrap();
        let hold = || {
            std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&p)
                .unwrap()
        };
        let f = hold();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(f);
        });
        assert_eq!(read(&p).unwrap().unwrap(), b"kept");
        t.join().unwrap();
        let _f = hold();
        assert!(read(&p).is_err());
    }
}
