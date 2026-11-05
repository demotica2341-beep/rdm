//! Where downloaded bytes go: the `Sink` trait, the local-file sink, and safe
//! filename handling.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::RwLock;

use crate::error::{Error, Result};

/// Positional byte storage for one download.
///
/// Workers call `write_at` concurrently, each on its own byte range, so
/// implementations must not hold a lock that serializes writers.
pub trait Sink: Send + Sync + 'static {
    /// Writes all of `data` at `offset`.
    fn write_at(&self, offset: u64, data: &[u8]) -> io::Result<()>;
    /// Sets the length (pre-allocation, or truncation on restart).
    fn set_len(&self, len: u64) -> io::Result<()>;
    /// Current length.
    fn size(&self) -> io::Result<u64>;
    /// Flushes data to durable storage.
    fn sync(&self) -> io::Result<()>;
    /// Opens a reader over the stored bytes (for checksum verification).
    fn reader(&self) -> io::Result<Box<dyn io::Read + Send>>;
    /// Makes the download visible under its final name.
    fn commit(&self) -> io::Result<PathBuf>;
    /// Removes partial data.
    fn discard(&self) -> io::Result<()>;
}

/// Writes into `<final>.part`, renamed to `<final>` on commit.
pub struct LocalFile {
    file: RwLock<Option<File>>,
    part: PathBuf,
    final_path: PathBuf,
}

impl LocalFile {
    /// Opens (or creates) the `.part` file for `final_path`. With `truncate`
    /// the old contents are discarded.
    pub fn open(final_path: &Path, truncate: bool) -> io::Result<Self> {
        let part = part_path(final_path);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(truncate)
            .open(&part)?;
        if truncate {
            set_sparse(&file);
        }
        Ok(Self {
            file: RwLock::new(Some(file)),
            part,
            final_path: final_path.to_owned(),
        })
    }

    pub fn part_path(&self) -> &Path {
        &self.part
    }

    fn with_file<T>(&self, f: impl FnOnce(&File) -> io::Result<T>) -> io::Result<T> {
        let guard = self
            .file
            .read()
            .map_err(|_| io::Error::other("sink lock poisoned"))?;
        match guard.as_ref() {
            Some(file) => f(file),
            None => Err(io::Error::other("sink already closed")),
        }
    }
}

impl Sink for LocalFile {
    fn write_at(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        self.with_file(|f| write_all_at(f, offset, data))
    }

    fn set_len(&self, len: u64) -> io::Result<()> {
        self.with_file(|f| f.set_len(len))
    }

    fn size(&self) -> io::Result<u64> {
        self.with_file(|f| Ok(f.metadata()?.len()))
    }

    fn sync(&self) -> io::Result<()> {
        self.with_file(|f| f.sync_data())
    }

    fn reader(&self) -> io::Result<Box<dyn io::Read + Send>> {
        Ok(Box::new(File::open(&self.part)?))
    }

    fn commit(&self) -> io::Result<PathBuf> {
        let mut guard = self
            .file
            .write()
            .map_err(|_| io::Error::other("sink lock poisoned"))?;
        if let Some(file) = guard.take() {
            file.sync_all()?;
        }
        std::fs::rename(&self.part, &self.final_path)?;
        sync_dir(self.final_path.parent());
        Ok(self.final_path.clone())
    }

    fn discard(&self) -> io::Result<()> {
        let mut guard = self
            .file
            .write()
            .map_err(|_| io::Error::other("sink lock poisoned"))?;
        guard.take();
        match std::fs::remove_file(&self.part) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

#[cfg(unix)]
fn write_all_at(f: &File, offset: u64, data: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    f.write_all_at(data, offset)
}

#[cfg(windows)]
fn write_all_at(f: &File, mut offset: u64, mut data: &[u8]) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !data.is_empty() {
        match f.seek_write(data, offset) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => {
                data = &data[n..];
                offset += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Marks a new file sparse on Windows, so pre-allocating it costs nothing
/// and a write far into the file does not first zero-fill everything before
/// it. Best effort: some file systems (FAT32, exFAT) do not support it.
/// Unix file systems create holes on `set_len` without being asked.
#[cfg(windows)]
fn set_sparse(file: &File) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_SPARSE;
    let mut returned = 0u32;
    // SAFETY: the handle is valid for the life of `file`; no buffers are
    // passed, and the call is synchronous (no OVERLAPPED).
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_SET_SPARSE,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        tracing::debug!(error = %io::Error::last_os_error(), "could not mark file sparse");
    }
}

#[cfg(not(windows))]
fn set_sparse(_file: &File) {}

/// Makes a rename durable on Unix by syncing the directory. No-op elsewhere.
pub(crate) fn sync_dir(dir: Option<&Path>) {
    #[cfg(unix)]
    if let Some(d) = dir
        && let Ok(f) = File::open(d)
    {
        let _ = f.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// Canonicalizes a directory, dropping the Windows `\\?\` prefix when the
/// path is an ordinary drive path, so paths stay readable.
pub fn canonical_dir(dir: &Path) -> io::Result<PathBuf> {
    let c = dir.canonicalize()?;
    if !c.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "destination is not a directory",
        ));
    }
    #[cfg(windows)]
    {
        let s = c.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            let b = rest.as_bytes();
            if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
                return Ok(PathBuf::from(rest));
            }
        }
    }
    Ok(c)
}

/// `<final>.part`
pub fn part_path(final_path: &Path) -> PathBuf {
    let mut s = final_path.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

/// Longest filename we produce, in bytes. Leaves room for `.part.rdm.tmp`
/// under the common 255-byte limit.
pub const MAX_NAME_BYTES: usize = 200;

const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM0", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6",
    "COM7", "COM8", "COM9", "LPT0", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    "COM¹", "COM²", "COM³", "LPT¹", "LPT²", "LPT³",
];

/// Turns an untrusted name into a single safe path component.
///
/// Strips directory separators and `..`, removes control and
/// Windows-forbidden characters, avoids Windows reserved device names, trims
/// trailing dots and spaces, and limits length. Never returns an empty name.
pub fn sanitize_filename(raw: &str) -> String {
    // Only keep what follows the last separator of either kind.
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let mut s: String = base
        .chars()
        .map(|c| match c {
            c if c.is_control() => '_',
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            // Unicode look-alikes of separators and bidi overrides that can
            // disguise extensions.
            '\u{2215}' | '\u{2044}' | '\u{29F8}' | '\u{FF0F}' | '\u{FF3C}' => '_',
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' => '_',
            c => c,
        })
        .collect();
    // Windows silently drops trailing dots and spaces; a leading dot would
    // make a hidden file. `..` and `.` become empty here.
    s = s
        .trim_end_matches(['.', ' '])
        .trim_start_matches(['.', ' '])
        .to_owned();
    if s.is_empty() {
        s = "download".to_owned();
    }
    // Reserved device names, with or without extension (CON.txt is also bad).
    let stem = s.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(&stem)) {
        s.insert(0, '_');
    }
    truncate_name(&s, MAX_NAME_BYTES)
}

/// Shortens a name to `max` bytes on a char boundary, keeping a short extension.
fn truncate_name(name: &str, max: usize) -> String {
    if name.len() <= max {
        return name.to_owned();
    }
    let ext = name
        .rfind('.')
        .map(|i| &name[i..])
        .filter(|e| e.len() <= 16 && e.len() < max / 2)
        .unwrap_or("");
    let mut budget = max - ext.len();
    while !name.is_char_boundary(budget) {
        budget -= 1;
    }
    let stem = name[..budget].trim_end_matches(['.', ' ']);
    format!("{stem}{ext}")
}

/// Joins a sanitized name onto `dir` and confirms the result's parent is
/// `dir` itself. `dir` must already be canonical.
pub fn path_in_dir(dir: &Path, name: &str) -> Result<PathBuf> {
    let mut comps = Path::new(name).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => {}
        _ => return Err(Error::UnsafePath(format!("`{name}` is not a plain file name"))),
    }
    let path = dir.join(name);
    if path.parent() != Some(dir) {
        return Err(Error::UnsafePath(format!("`{name}` escapes the download folder")));
    }
    Ok(path)
}

/// Picks `name`, or `name (1).ext`, `name (2).ext`, ... such that neither the
/// final file nor its `.part` exists yet.
pub fn unique_name(dir: &Path, name: &str) -> Result<String> {
    let taken = |n: &str| -> Result<bool> {
        let p = path_in_dir(dir, n)?;
        Ok(p.exists() || part_path(&p).exists())
    };
    if !taken(name)? {
        return Ok(name.to_owned());
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for i in 1..10_000 {
        let candidate = truncate_name(&format!("{stem} ({i}){ext}"), MAX_NAME_BYTES);
        if !taken(&candidate)? {
            return Ok(candidate);
        }
    }
    Err(Error::UnsafePath("could not find a free file name".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_hostile_names() {
        let s = sanitize_filename;
        assert_eq!(s("../../x"), "x");
        assert_eq!(s("..\\..\\windows\\system32\\evil.dll"), "evil.dll");
        assert_eq!(s("/etc/passwd"), "passwd");
        assert_eq!(s(".."), "download");
        assert_eq!(s("."), "download");
        assert_eq!(s(""), "download");
        assert_eq!(s("dir/"), "download");
        assert_eq!(s("CON"), "_CON");
        assert_eq!(s("nul.txt"), "_nul.txt");
        assert_eq!(s("com1"), "_com1");
        assert_eq!(s("LPT9.tar.gz"), "_LPT9.tar.gz");
        assert_eq!(s("console.txt"), "console.txt");
        assert_eq!(s("a\0b\nc\r.txt"), "a_b_c_.txt");
        assert_eq!(s("what?.txt"), "what_.txt");
        assert_eq!(s("C:evil"), "C_evil");
        assert_eq!(s("trailing. . ."), "trailing");
        assert_eq!(s(".bashrc"), "bashrc");
        assert_eq!(s("exe\u{202E}txt.exe"), "exe_txt.exe");
        assert_eq!(s("a\u{2215}b"), "a_b");
    }

    #[test]
    fn sanitize_limits_length() {
        let long = format!("{}.tar.gz", "a".repeat(1000));
        let out = sanitize_filename(&long);
        assert!(out.len() <= MAX_NAME_BYTES);
        assert!(out.ends_with(".gz"));
        let wide = "é".repeat(500);
        let out = sanitize_filename(&wide);
        assert!(out.len() <= MAX_NAME_BYTES);
        assert!(out.chars().all(|c| c == 'é'));
    }

    #[test]
    fn path_must_stay_in_dir() {
        let dir = std::env::temp_dir();
        assert!(path_in_dir(&dir, "ok.txt").is_ok());
        assert!(path_in_dir(&dir, "../x").is_err());
        assert!(path_in_dir(&dir, "a/b").is_err());
        assert!(path_in_dir(&dir, "..").is_err());
        assert!(path_in_dir(&dir, "").is_err());
        #[cfg(windows)]
        assert!(path_in_dir(&dir, "C:\\x").is_err());
        #[cfg(unix)]
        assert!(path_in_dir(&dir, "/x").is_err());
    }

    #[test]
    fn unique_names_skip_existing() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().canonicalize().unwrap();
        assert_eq!(unique_name(&d, "f.txt").unwrap(), "f.txt");
        std::fs::write(d.join("f.txt"), b"x").unwrap();
        assert_eq!(unique_name(&d, "f.txt").unwrap(), "f (1).txt");
        std::fs::write(d.join("f (1).txt.part"), b"x").unwrap();
        assert_eq!(unique_name(&d, "f.txt").unwrap(), "f (2).txt");
    }

    #[test]
    fn local_file_positional_writes() {
        let dir = tempfile::tempdir().unwrap();
        let final_path = dir.path().join("out.bin");
        let sink = LocalFile::open(&final_path, true).unwrap();
        sink.set_len(10).unwrap();
        sink.write_at(5, b"world").unwrap();
        sink.write_at(0, b"hello").unwrap();
        sink.sync().unwrap();
        assert_eq!(sink.commit().unwrap(), final_path);
        assert_eq!(std::fs::read(&final_path).unwrap(), b"helloworld");
        assert!(!part_path(&final_path).exists());
    }

    #[cfg(windows)]
    #[test]
    fn new_part_files_are_sparse() {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_SPARSE_FILE: u32 = 0x200;
        let dir = tempfile::tempdir().unwrap();
        let sink = LocalFile::open(&dir.path().join("big.bin"), true).unwrap();
        sink.set_len(1 << 30).unwrap();
        let attrs = std::fs::metadata(sink.part_path()).unwrap().file_attributes();
        assert_ne!(attrs & FILE_ATTRIBUTE_SPARSE_FILE, 0, "attributes {attrs:#x}");
        sink.discard().unwrap();
    }

    /// Hostile-looking input: separators, dots, Windows-forbidden and control
    /// characters, spaces, look-alike slashes, bidi overrides, reserved names.
    fn hostile() -> impl proptest::strategy::Strategy<Value = String> {
        use proptest::prelude::*;
        prop_oneof![
            any::<String>(),
            r#"[./\\a-zA-Z0-9:*?"<>| \x00-\x1f\u{2215}\u{202E}é]{0,400}"#,
            r"(CON|nul|Com1|LPT9|AUX|prn)(\.[a-z]{0,4}){0,2}[ .]{0,3}",
        ]
    }

    proptest::proptest! {
        #[test]
        fn sanitized_names_are_always_safe(raw in hostile()) {
            let s = sanitize_filename(&raw);
            proptest::prop_assert!(!s.is_empty());
            proptest::prop_assert!(s.len() <= MAX_NAME_BYTES, "{} bytes", s.len());
            proptest::prop_assert!(
                !s.chars().any(|c| c.is_control() || r#"/\<>:"|?*"#.contains(c)),
                "{:?}", s
            );
            proptest::prop_assert!(!s.starts_with(['.', ' ']) && !s.ends_with(['.', ' ']), "{:?}", s);
            let stem = s.split('.').next().unwrap().trim_end().to_ascii_uppercase();
            proptest::prop_assert!(!RESERVED.iter().any(|r| r.eq_ignore_ascii_case(&stem)), "{:?}", s);
            let dir = std::env::temp_dir();
            let p = path_in_dir(&dir, &s);
            proptest::prop_assert!(p.is_ok(), "{:?}: {:?}", s, p);
            // Idempotent: sanitizing a safe name changes nothing.
            proptest::prop_assert_eq!(sanitize_filename(&s), s);
        }
    }
}
