//! Updating rdm from its GitHub releases: the programs, and the browser
//! extension folders the installer keeps next to them.
//!
//! A release carries, next to the zip, the programs under fixed names, the
//! extension as `rdm-extension.zip` and `rdm-extension-firefox.zip`, a
//! `version.txt` and `SHA256SUMS.txt`. Updating downloads what is installed
//! here with rdm's own engine, which checks each file against its SHA-256
//! from the sums file, and only then swaps anything in. The checksums guard
//! against a damaged or truncated download. The sums file is signed with a
//! key that never touches GitHub (`release-key.pub` holds its public half),
//! so someone who gets into the GitHub account still can't hand out a
//! program that rdm would install. The signature names the version, so an
//! old signed release can't be passed off as a new one either.
//!
//! The installer lays rdm out as `<root>\bin\rdm.exe`, `<root>\bin\rdm-host.exe`,
//! `<root>\extension` and `<root>\extension-firefox`, so the extension
//! folders are found next to the program's folder.

use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use rdm_core::{Config, Downloader, NetConfig, NetworkPolicy, Request};

use crate::{Library, Prefs, now};

/// The GitHub repository releases come from.
pub const REPO: &str = "demotica2341-beep/rdm";

/// Overrides where releases are fetched from (used by tests).
const BASE_ENV: &str = "RDM_UPDATE_BASE";

/// The key releases are signed with, in minisign's format. While the file
/// holds no key, only checksums are checked.
const RELEASE_KEY: &str = include_str!("../release-key.pub");

/// The key to use together with [`BASE_ENV`]. Ignored for real releases.
const KEY_ENV: &str = "RDM_UPDATE_KEY";

/// This build's version.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// Seconds between automatic looks for a newer release.
pub const CHECK_EVERY: u64 = 24 * 60 * 60;

/// The extension packages in a release, and the folders they unpack into.
const EXTENSIONS: [(&str, &str); 2] = [
    ("rdm-extension.zip", "extension"),
    ("rdm-extension-firefox.zip", "extension-firefox"),
];

/// Where the latest release's files are, and whether that is a test server
/// on this machine (which the engine refuses unless told otherwise).
fn base() -> (String, bool) {
    match std::env::var(BASE_ENV) {
        Ok(b) if !b.is_empty() => (b.trim_end_matches('/').to_owned(), true),
        _ => (
            format!("https://github.com/{REPO}/releases/latest/download"),
            false,
        ),
    }
}

/// Release file names for this platform: (rdm, rdm-host).
fn assets() -> Result<(&'static str, &'static str)> {
    if cfg!(all(windows, target_arch = "x86_64")) {
        Ok(("rdm-windows-x64.exe", "rdm-host-windows-x64.exe"))
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Ok(("rdm-linux-x64", "rdm-host-linux-x64"))
    } else {
        bail!("there are no prebuilt releases for this platform; build rdm from source to update")
    }
}

fn program(dir: &Path, name: &str) -> PathBuf {
    dir.join(if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    })
}

/// `1.2.3` or `1.2.3-rc1` as numbers plus the pre-release part.
fn parse_version(v: &str) -> Option<([u64; 3], Option<String>)> {
    let v = v.trim().trim_start_matches('v');
    let (core, pre) = match v.split_once('-') {
        Some((c, p)) => (c, Some(p.to_owned())),
        None => (v, None),
    };
    let mut parts = core.split('.');
    let mut n = [0u64; 3];
    for slot in &mut n {
        *slot = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some((n, pre))
}

/// Whether `candidate` is a later version than `current`. A release is
/// later than its own pre-releases (1.0.0 > 1.0.0-rc1).
pub fn is_newer(candidate: &str, current: &str) -> bool {
    let (Some((a, a_pre)), Some((b, b_pre))) = (parse_version(candidate), parse_version(current)) else {
        return false;
    };
    match a.cmp(&b) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => match (a_pre, b_pre) {
            (None, Some(_)) => true,
            (Some(x), Some(y)) => x > y,
            _ => false,
        },
    }
}

/// The public key in a minisign key file, or `None` if it holds none.
fn key_in(file: &str) -> Option<&str> {
    file.lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("untrusted comment:"))
}

/// The key the release must be signed with.
fn release_key(local: bool) -> Option<String> {
    if local {
        std::env::var(KEY_ENV).ok().filter(|k| !k.is_empty())
    } else {
        key_in(RELEASE_KEY).map(str::to_owned)
    }
}

/// What a release's signature says about it, e.g. `rdm 0.3.0`.
pub fn signed_comment(version: &str) -> String {
    format!("rdm {version}")
}

/// Checks that `signature` is `key`'s signature of `sums`, for a version
/// later than `current`.
fn verify_sums(key: &str, sums: &str, signature: &str, current: &str) -> Result<()> {
    let key = minisign_verify::PublicKey::from_base64(key)
        .map_err(|e| anyhow::anyhow!("rdm's own release key is damaged: {e}"))?;
    let bad =
        |e| anyhow::anyhow!("this release is not signed by rdm's release key ({e}); nothing was installed");
    let signature = minisign_verify::Signature::decode(signature).map_err(bad)?;
    key.verify(sums.as_bytes(), &signature, false).map_err(bad)?;
    let comment = signature.trusted_comment();
    if !comment
        .strip_prefix("rdm ")
        .is_some_and(|version| is_newer(version, current))
    {
        bail!("the signature is for `{comment}`, which is not newer than {current}; nothing was installed");
    }
    Ok(())
}

/// The SHA-256 for `name` in a `sha256sum` listing.
fn sum_for(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, file) = line.split_once(char::is_whitespace)?;
        let file = file.trim().trim_start_matches('*');
        (file == name && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| hash.to_lowercase())
    })
}

fn downloader(local: bool) -> Result<Downloader> {
    Downloader::new(Config {
        network: NetConfig {
            policy: if local {
                NetworkPolicy::AllowPrivate
            } else {
                NetworkPolicy::PublicOnly
            },
            ..NetConfig::default()
        },
        ..Config::default()
    })
    .context("could not set up the HTTP client")
}

/// Downloads `name` from the latest release into `dir`, checked against
/// `sha256` if given.
async fn fetch(
    dl: &Downloader,
    base: &str,
    name: &str,
    dir: &Path,
    sha256: Option<String>,
) -> Result<PathBuf> {
    let mut req = Request::new(format!("{base}/{name}"), dir).file_name(name);
    req.sha256 = sha256;
    dl.start(req)
        .wait()
        .await
        .map_err(|e| match e {
            // The "latest release" address answers 404 until the project
            // has published one.
            rdm_core::Error::NotFound(_) if name == "version.txt" => {
                anyhow::anyhow!("no release of rdm has been published to update from yet")
            }
            e => anyhow::anyhow!("{e}"),
        })
        .with_context(|| format!("downloading {name}"))
}

async fn fetch_text(dl: &Downloader, base: &str, name: &str) -> Result<String> {
    let tmp = tempdir()?;
    let path = fetch(dl, base, name, &tmp.0, None).await?;
    let text = fs::read_to_string(&path).with_context(|| format!("reading {name}"))?;
    Ok(text)
}

/// A folder that is deleted again when dropped.
struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn tempdir() -> Result<TempDir> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "rdm-update-{}-{}-{}",
        std::process::id(),
        now(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(TempDir(dir))
}

/// The latest release's version if it is newer than this program.
pub async fn newer_version() -> Result<Option<String>> {
    let (base, local) = base();
    let dl = downloader(local)?;
    let latest = fetch_text(&dl, &base, "version.txt").await?;
    let latest = latest.trim().trim_start_matches('v').to_owned();
    if parse_version(&latest).is_none() {
        bail!("the release's version.txt doesn't hold a version");
    }
    Ok(is_newer(&latest, CURRENT).then_some(latest))
}

/// Puts `new` in place of `target`. The old file is renamed aside first:
/// Windows won't overwrite a program that is running (this one, or the
/// rdm-host a browser has open) but does allow renaming it.
fn swap_in(new: &Path, target: &Path) -> Result<()> {
    let old = old_name(target);
    let _ = fs::remove_file(&old);
    let had = target.exists();
    if had {
        fs::rename(target, &old).with_context(|| format!("moving {} aside", target.display()))?;
    }
    // The download may be on another drive than the install folder.
    let placed = fs::rename(new, target).or_else(|_| fs::copy(new, target).map(|_| ()));
    if let Err(e) = placed {
        if had {
            let _ = fs::rename(&old, target); // put the old one back
        }
        return Err(e).with_context(|| format!("installing {}", target.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(target, fs::Permissions::from_mode(0o755));
    }
    // Gone at once on Linux; on Windows it stays until the old program exits.
    let _ = fs::remove_file(&old);
    Ok(())
}

/// The name an old program or folder is given while its replacement is put
/// in place.
fn old_name(target: &Path) -> PathBuf {
    with_suffix(target, "old")
}

fn with_suffix(target: &Path, suffix: &str) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_owned();
    name.push(format!(".{suffix}"));
    target.with_file_name(name)
}

/// Unpacks a zip into `dest`, which must not exist yet. Entries that would
/// land outside `dest` are refused.
fn unzip(zip: &Path, dest: &Path) -> Result<()> {
    let file = File::open(zip).with_context(|| format!("opening {}", zip.display()))?;
    let mut archive = zip::ZipArchive::new(file).with_context(|| format!("reading {}", zip.display()))?;
    fs::create_dir_all(dest)?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let Some(rel) = entry.enclosed_name() else {
            bail!(
                "{} holds an unsafe path: {:?}",
                zip.display(),
                entry.name().unwrap_or_default()
            );
        };
        let out = dest.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut w = File::create(&out).with_context(|| format!("writing {}", out.display()))?;
        std::io::copy(&mut entry, &mut w)?;
    }
    if !dest.join("manifest.json").is_file() {
        bail!("{} is not a browser extension (no manifest.json)", zip.display());
    }
    Ok(())
}

/// Copies every file under `from` into `to`, replacing files of the same
/// name.
fn copy_into(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let dest = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_into(&entry.path(), &dest)?;
        } else {
            fs::copy(entry.path(), &dest).with_context(|| format!("writing {}", dest.display()))?;
        }
    }
    Ok(())
}

/// Puts the folder `new` in place of `target`. If the browser holds a file
/// in `target` open, so the folder can't be moved, the new files are copied
/// over the old ones instead.
fn swap_dir(new: &Path, target: &Path) -> Result<()> {
    let old = old_name(target);
    let _ = fs::remove_dir_all(&old);
    if fs::rename(target, &old).is_ok() {
        if let Err(e) = fs::rename(new, target) {
            let _ = fs::rename(&old, target);
            return Err(e).with_context(|| format!("installing {}", target.display()));
        }
        let _ = fs::remove_dir_all(&old);
    } else {
        copy_into(new, target)?;
        let _ = fs::remove_dir_all(new);
    }
    Ok(())
}

/// The installed extension folders next to the program folder `dir`.
fn extension_dirs(dir: &Path) -> Vec<(&'static str, PathBuf)> {
    let Some(root) = dir.parent() else {
        return Vec::new();
    };
    EXTENSIONS
        .iter()
        .map(|(asset, folder)| (*asset, root.join(folder)))
        .filter(|(_, d)| d.join("manifest.json").is_file())
        .collect()
}

/// Deletes what an earlier update left behind. On Windows the old `rdm.exe`
/// can't be deleted while it is still the running program, so it is
/// removed the next time rdm starts.
pub fn clean_up() {
    let Ok(exe) = std::env::current_exe() else { return };
    let Some(dir) = exe.parent() else { return };
    for name in ["rdm", "rdm-host"] {
        let _ = fs::remove_file(old_name(&program(dir, name)));
    }
    if let Some(root) = dir.parent() {
        for (_, folder) in EXTENSIONS {
            let target = root.join(folder);
            let _ = fs::remove_dir_all(old_name(&target));
            let _ = fs::remove_dir_all(with_suffix(&target, "new"));
        }
    }
}

/// Whether this program was built in a source tree (`target/release`).
pub fn built_from_source(exe: &Path) -> bool {
    let mut up = exe.parent().into_iter().flat_map(Path::ancestors);
    matches!(
        (up.next().and_then(Path::file_name), up.next().and_then(Path::file_name)),
        (Some(profile), Some(target)) if (profile == "release" || profile == "debug") && target == "target"
    )
}

/// Whether npm installed this program (the package `rdm-cli`).
pub fn installed_by_npm(exe: &Path) -> bool {
    exe.components().any(|c| c.as_os_str() == "node_modules")
}

/// How to update a copy of rdm that must not replace itself, because
/// something else manages its files. `None` for an ordinary install.
pub fn by_hand(exe: &Path) -> Option<&'static str> {
    if installed_by_npm(exe) {
        Some("This rdm was installed with npm: close rdm and run `npm install -g rdm-cli@latest`.")
    } else if built_from_source(exe) {
        Some("This rdm was built from source: update the source and run install.cmd.")
    } else {
        None
    }
}

/// What was replaced by [`install`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Installed {
    pub programs: Vec<PathBuf>,
    pub extensions: Vec<PathBuf>,
}

/// Held while this process installs an update into a folder, so the
/// download manager and the browser host never install at the same time.
/// The lock file lives in the temp folder, named after the install folder,
/// so nothing is left in the install folder.
fn lock(dir: &Path) -> Result<File> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    dir.hash(&mut h);
    let path = std::env::temp_dir().join(format!("rdm-update-{:016x}.lock", h.finish()));
    let f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .context("creating the update lock")?;
    match f.try_lock() {
        Ok(()) => Ok(f),
        Err(fs::TryLockError::WouldBlock) => bail!("another rdm is installing an update right now"),
        Err(fs::TryLockError::Error(e)) => Err(e).context("taking the update lock"),
    }
}

/// Installs the latest release over the rdm whose program is `exe`: the
/// programs in its folder, and the extension folders next to it. Everything
/// is downloaded and verified before anything is replaced. `log` hears
/// about each step.
pub async fn install(exe: &Path, log: &mut (dyn FnMut(String) + Send)) -> Result<Installed> {
    if let Some(how) = by_hand(exe) {
        bail!("{how} ({})", exe.display());
    }
    let dir = exe.parent().context("this program has no folder")?.to_owned();
    let _lock = lock(&dir)?;
    let (rdm_asset, host_asset) = assets()?;

    let (base, local) = base();
    let dl = downloader(local)?;
    let sums = fetch_text(&dl, &base, "SHA256SUMS.txt").await?;
    if let Some(key) = release_key(local) {
        let signature = fetch_text(&dl, &base, "SHA256SUMS.txt.minisig")
            .await
            .context("this release has no signature; nothing was installed")?;
        verify_sums(&key, &sums, &signature, CURRENT)?;
    }
    let tmp = tempdir()?;

    let mut programs = Vec::new();
    for (asset, target) in [
        (rdm_asset, program(&dir, "rdm")),
        (host_asset, program(&dir, "rdm-host")),
    ] {
        // Only update what is installed here (and always this program).
        if target != exe && !target.exists() {
            continue;
        }
        let sum =
            sum_for(&sums, asset).with_context(|| format!("the release has no checksum for {asset}"))?;
        programs.push((fetch(&dl, &base, asset, &tmp.0, Some(sum)).await?, target));
    }

    let mut extensions = Vec::new();
    for (asset, target) in extension_dirs(&dir) {
        // Releases before 0.2.5 had no extension packages.
        let Some(sum) = sum_for(&sums, asset) else {
            log(format!(
                "the release has no {asset}; the extension was left as it is"
            ));
            continue;
        };
        let zip = fetch(&dl, &base, asset, &tmp.0, Some(sum)).await?;
        let new = with_suffix(&target, "new");
        let _ = fs::remove_dir_all(&new);
        if let Err(e) = unzip(&zip, &new) {
            let _ = fs::remove_dir_all(&new);
            return Err(e);
        }
        extensions.push((new, target));
    }

    let mut done = Installed::default();
    for (file, target) in programs {
        swap_in(&file, &target)?;
        log(format!("updated {}", target.display()));
        done.programs.push(target);
    }
    for (new, target) in extensions {
        swap_dir(&new, &target)?;
        log(format!("updated {}", target.display()));
        done.extensions.push(target);
    }
    Ok(done)
}

/// The result of [`check`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// This is the latest version.
    UpToDate,
    /// A newer version exists and was not installed: automatic updates are
    /// off, or it has to be installed as `by_hand` says.
    Available {
        version: String,
        by_hand: Option<&'static str>,
    },
    /// A newer version was installed. It runs from the next start.
    Installed { version: String, installed: Installed },
}

/// Looks for a newer release, and installs it over `exe` if `install_it`.
pub async fn check(exe: &Path, install_it: bool, log: &mut (dyn FnMut(String) + Send)) -> Result<Outcome> {
    let Some(version) = newer_version().await? else {
        return Ok(Outcome::UpToDate);
    };
    let by_hand = by_hand(exe);
    if !install_it || by_hand.is_some() {
        return Ok(Outcome::Available { version, by_hand });
    }
    let installed = install(exe, log).await?;
    Ok(Outcome::Installed { version, installed })
}

/// Whether updates install by themselves (`/update auto on`). Off unless
/// the user turned it on.
pub fn auto_on(prefs: &Prefs) -> bool {
    prefs.auto_update == Some(true)
}

/// Whether an automatic look for a newer release is due: looks are on and
/// the last was a day or more ago.
pub fn check_due(prefs: &Prefs, now: u64) -> bool {
    prefs.updates != Some(false)
        && !prefs
            .update_checked
            .is_some_and(|t| now.saturating_sub(t) < CHECK_EVERY)
}

/// The newer version the last look found, if it can be installed.
pub fn available(prefs: &Prefs) -> Option<String> {
    prefs.update_available.clone().filter(|v| is_newer(v, CURRENT))
}

/// Remembers what a look found, for [`available`].
pub fn remember(prefs: &mut Prefs, found: &Outcome) {
    prefs.update_available = match found {
        Outcome::Available {
            version,
            by_hand: None,
        } => Some(version.clone()),
        _ => None,
    };
}

/// The browser host's daily look: if one is due, notes it in the saved
/// settings and looks, installing if automatic updates are on. `None` if
/// no look was due.
pub async fn daily(
    lib: &Library,
    exe: &Path,
    log: &mut (dyn FnMut(String) + Send),
) -> Result<Option<Outcome>> {
    let t = now();
    if !check_due(&lib.prefs(), t) {
        return Ok(None);
    }
    let prefs = lib.update_prefs(|p| p.update_checked = Some(t))?;
    let found = check(exe, auto_on(&prefs), log).await?;
    lib.update_prefs(|p| remember(p, &found))?;
    Ok(Some(found))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn versions_compare_as_numbers() {
        assert!(is_newer("0.2.0", "0.1.9"));
        assert!(is_newer("0.10.0", "0.9.0"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
        // A release is newer than its pre-releases, and not the reverse.
        assert!(is_newer("1.0.0", "1.0.0-rc1"));
        assert!(!is_newer("1.0.0-rc1", "1.0.0"));
        assert!(is_newer("1.0.0-rc2", "1.0.0-rc1"));
        // Anything unreadable is never "newer".
        assert!(!is_newer("latest", "0.1.0"));
        assert!(!is_newer("1.2", "0.1.0"));
        assert!(!is_newer("<html>", "0.1.0"));
    }

    #[test]
    fn only_a_newer_release_signed_with_the_key_is_accepted() {
        use minisign::{KeyAlgorithm, KeyPair, sign};
        let pair = || KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
        let (ours, theirs) = (pair(), pair());
        let key = ours.pk.to_base64();
        let make = |k: &KeyPair, text: &str, version: &str| {
            sign(
                Some(&k.pk),
                &k.sk,
                text.as_bytes(),
                Some(&signed_comment(version)),
                None,
            )
            .unwrap()
            .to_string()
        };
        let sums = "abc  rdm.exe\n";
        let good = make(&ours, sums, "0.4.0");
        verify_sums(&key, sums, &good, "0.3.0").unwrap();
        let err = |sums: &str, sig: &str, current: &str| {
            verify_sums(&key, sums, sig, current).unwrap_err().to_string()
        };
        assert!(err("abd  rdm.exe\n", &good, "0.3.0").contains("not signed"));
        assert!(err(sums, &make(&theirs, sums, "0.4.0"), "0.3.0").contains("not signed"));
        assert!(err(sums, "", "0.3.0").contains("not signed"));
        // An old release served again under a new version number.
        assert!(err(sums, &good, "0.4.0").contains("not newer"));
        // The signed version can't be edited.
        let edited = good.replace("rdm 0.4.0", "rdm 9.0.0");
        assert_ne!(edited, good);
        assert!(err(sums, &edited, "0.4.0").contains("not signed"));
    }

    #[test]
    fn the_release_key_file_is_empty_or_a_key() {
        if let Some(k) = key_in(RELEASE_KEY) {
            minisign_verify::PublicKey::from_base64(k).unwrap();
        }
        assert_eq!(key_in("untrusted comment: x\n\nRWabc\n"), Some("RWabc"));
        assert_eq!(key_in("untrusted comment: x\n"), None);
    }

    #[test]
    fn a_found_update_is_remembered_until_installed() {
        let mut p = Prefs::default();
        let found = |by_hand| Outcome::Available {
            version: "99.0.0".into(),
            by_hand,
        };
        remember(&mut p, &found(None));
        assert_eq!(available(&p).as_deref(), Some("99.0.0"));
        remember(&mut p, &found(Some("do it yourself")));
        assert_eq!(available(&p), None);
        p.update_available = Some("0.0.1".into());
        assert_eq!(available(&p), None, "left over from before this version");
    }

    #[test]
    fn checksums_are_found_by_exact_name() {
        let sums = "\
aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  rdm-host-windows-x64.exe
BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB *rdm-windows-x64.exe
short  rdm-linux-x64
";
        assert_eq!(sum_for(sums, "rdm-windows-x64.exe"), Some("b".repeat(64)));
        assert_eq!(sum_for(sums, "rdm-host-windows-x64.exe"), Some("a".repeat(64)));
        assert_eq!(sum_for(sums, "rdm-linux-x64"), None);
        assert_eq!(sum_for(sums, "windows-x64.exe"), None);
    }

    #[test]
    fn swapping_replaces_the_file_and_can_be_repeated() {
        let d = tempfile::tempdir().unwrap();
        let target = d.path().join("rdm.exe");
        fs::write(&target, b"old").unwrap();
        for content in [&b"new"[..], &b"newer"[..]] {
            let new = d.path().join("download");
            fs::write(&new, content).unwrap();
            swap_in(&new, &target).unwrap();
            assert_eq!(fs::read(&target).unwrap(), content);
            assert!(!new.exists());
        }
        // Installing where nothing was before works too.
        let fresh = d.path().join("rdm-host.exe");
        let new = d.path().join("download");
        fs::write(&new, b"host").unwrap();
        swap_in(&new, &fresh).unwrap();
        assert_eq!(fs::read(&fresh).unwrap(), b"host");
    }

    #[tokio::test]
    async fn a_copy_npm_installed_is_left_to_npm() {
        let exe = Path::new("/usr/lib/node_modules/rdm-cli/node_modules/rdm-cli-linux-x64/rdm");
        assert!(by_hand(exe).unwrap().contains("npm install -g rdm-cli@latest"));
        assert!(by_hand(Path::new("/usr/local/bin/rdm")).is_none());
        let e = install(exe, &mut |_| {}).await.unwrap_err().to_string();
        assert!(e.contains("npm install -g"), "{e}");
    }

    #[test]
    fn source_builds_are_recognised() {
        assert!(built_from_source(Path::new("/src/rdm/target/release/rdm")));
        assert!(!built_from_source(Path::new("/usr/local/bin/rdm")));
        assert!(!built_from_source(Path::new("/opt/target/bin/rdm")));
        // Backslash paths only split into folders on Windows.
        #[cfg(windows)]
        {
            assert!(built_from_source(Path::new(r"D:\rdm\target\debug\rdm.exe")));
            assert!(!built_from_source(Path::new(
                r"C:\Users\me\AppData\Local\rdm\bin\rdm.exe"
            )));
        }
    }

    fn make_zip(path: &Path, files: &[(&str, &[u8])]) {
        let mut w = zip::ZipWriter::new(File::create(path).unwrap());
        for (name, data) in files {
            w.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap();
    }

    #[test]
    fn an_extension_folder_is_replaced_whole() {
        let d = tempfile::tempdir().unwrap();
        let target = d.path().join("extension");
        fs::create_dir_all(target.join("icons")).unwrap();
        fs::write(target.join("manifest.json"), b"{\"version\":\"1\"}").unwrap();
        fs::write(target.join("gone.js"), b"removed in the new version").unwrap();
        let zip = d.path().join("rdm-extension.zip");
        make_zip(
            &zip,
            &[("manifest.json", b"{\"version\":\"2\"}"), ("icons/a.png", b"png")],
        );
        let new = with_suffix(&target, "new");
        unzip(&zip, &new).unwrap();
        swap_dir(&new, &target).unwrap();
        assert_eq!(
            fs::read(target.join("manifest.json")).unwrap(),
            b"{\"version\":\"2\"}"
        );
        assert_eq!(fs::read(target.join("icons/a.png")).unwrap(), b"png");
        assert!(!target.join("gone.js").exists());
        assert!(!new.exists() && !old_name(&target).exists());
    }

    #[test]
    fn a_zip_that_escapes_its_folder_or_is_no_extension_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let zip = d.path().join("bad.zip");
        make_zip(&zip, &[("manifest.json", b"{}"), ("../evil.txt", b"x")]);
        assert!(unzip(&zip, &d.path().join("out")).is_err());
        assert!(!d.path().join("evil.txt").exists());

        let zip = d.path().join("empty.zip");
        make_zip(&zip, &[("readme.txt", b"x")]);
        assert!(unzip(&zip, &d.path().join("out2")).is_err());
    }

    #[test]
    fn copying_over_keeps_the_folder_and_replaces_files() {
        let d = tempfile::tempdir().unwrap();
        let (from, to) = (d.path().join("from"), d.path().join("to"));
        fs::create_dir_all(from.join("sub")).unwrap();
        fs::create_dir_all(&to).unwrap();
        fs::write(from.join("a.js"), b"new").unwrap();
        fs::write(from.join("sub/b.js"), b"b").unwrap();
        fs::write(to.join("a.js"), b"old").unwrap();
        copy_into(&from, &to).unwrap();
        assert_eq!(fs::read(to.join("a.js")).unwrap(), b"new");
        assert_eq!(fs::read(to.join("sub/b.js")).unwrap(), b"b");
    }

    #[test]
    fn extension_folders_are_found_next_to_the_program_folder() {
        let d = tempfile::tempdir().unwrap();
        let bin = d.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        assert!(extension_dirs(&bin).is_empty());
        fs::create_dir_all(d.path().join("extension")).unwrap();
        fs::write(d.path().join("extension/manifest.json"), b"{}").unwrap();
        // A folder without a manifest isn't an installed extension.
        fs::create_dir_all(d.path().join("extension-firefox")).unwrap();
        let found = extension_dirs(&bin);
        assert_eq!(found, vec![("rdm-extension.zip", d.path().join("extension"))]);
    }

    #[test]
    fn only_one_process_installs_at_a_time() {
        let d = tempfile::tempdir().unwrap();
        let held = lock(d.path()).unwrap();
        assert!(lock(d.path()).is_err());
        drop(held);
        assert!(lock(d.path()).is_ok());
    }

    #[test]
    fn a_daily_look_is_due_once_a_day_unless_turned_off() {
        let mut p = Prefs::default();
        assert!(check_due(&p, 1_000_000));
        p.update_checked = Some(1_000_000);
        assert!(!check_due(&p, 1_000_000 + CHECK_EVERY - 1));
        assert!(check_due(&p, 1_000_000 + CHECK_EVERY));
        p.updates = Some(false);
        assert!(!check_due(&p, 9_000_000));
        // Installing by itself is opt-in.
        assert!(!auto_on(&Prefs::default()));
        p.auto_update = Some(true);
        assert!(auto_on(&p));
    }
}
