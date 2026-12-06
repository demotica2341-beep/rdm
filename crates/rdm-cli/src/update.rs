//! `rdm update`: replaces rdm with the latest release from GitHub.
//!
//! A release carries, next to the zip, the programs under fixed names, a
//! `version.txt` and `SHA256SUMS.txt`. Updating downloads the programs with
//! rdm's own engine, which checks each against its SHA-256 from the sums
//! file, and then swaps them in. The checksums guard against a damaged or
//! truncated download; like the download itself they come from GitHub over
//! HTTPS, so they do not protect against a compromised GitHub account.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use rdm_core::{Config, Downloader, NetConfig, NetworkPolicy, Request};

/// The GitHub repository releases come from.
const REPO: &str = "demotica2341-beep/rdm";

/// Overrides where releases are fetched from (used by tests).
const BASE_ENV: &str = "RDM_UPDATE_BASE";

const CURRENT: &str = env!("CARGO_PKG_VERSION");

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
fn is_newer(candidate: &str, current: &str) -> bool {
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
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {name}"))?;
    Ok(text)
}

/// A folder that is deleted again when dropped.
struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tempdir() -> Result<TempDir> {
    let dir = std::env::temp_dir().join(format!(
        "rdm-update-{}-{}",
        std::process::id(),
        rdm_library::now()
    ));
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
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
    let _ = std::fs::remove_file(&old);
    let had = target.exists();
    if had {
        std::fs::rename(target, &old).with_context(|| format!("moving {} aside", target.display()))?;
    }
    // The download may be on another drive than the install folder.
    let placed = std::fs::rename(new, target).or_else(|_| std::fs::copy(new, target).map(|_| ()));
    if let Err(e) = placed {
        if had {
            let _ = std::fs::rename(&old, target); // put the old one back
        }
        return Err(e).with_context(|| format!("installing {}", target.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(target, std::fs::Permissions::from_mode(0o755));
    }
    // Gone at once on Linux; on Windows it stays until the old program exits.
    let _ = std::fs::remove_file(&old);
    Ok(())
}

/// The name an old program is given while its replacement is put in place.
fn old_name(target: &Path) -> PathBuf {
    target.with_extension(match target.extension().and_then(|e| e.to_str()) {
        Some(ext) => format!("{ext}.old"),
        None => "old".to_owned(),
    })
}

/// Deletes what an earlier update left behind. On Windows the old `rdm.exe`
/// can't be deleted while it is still the running program, so it is
/// removed the next time rdm starts.
pub fn clean_up() {
    let Ok(exe) = std::env::current_exe() else { return };
    let host = exe.with_file_name(if cfg!(windows) { "rdm-host.exe" } else { "rdm-host" });
    for target in [exe, host] {
        let _ = std::fs::remove_file(old_name(&target));
    }
}

/// Whether this program was built in a source tree (`target/release`).
fn built_from_source(exe: &Path) -> bool {
    let mut up = exe.parent().into_iter().flat_map(Path::ancestors);
    matches!(
        (up.next().and_then(Path::file_name), up.next().and_then(Path::file_name)),
        (Some(profile), Some(target)) if (profile == "release" || profile == "debug") && target == "target"
    )
}

/// `rdm update [--check]`.
pub async fn run(check_only: bool) -> Result<ExitCode> {
    let Some(latest) = newer_version().await.context("couldn't look for a newer rdm")? else {
        println!("rdm {CURRENT} is the latest version.");
        return Ok(ExitCode::SUCCESS);
    };
    if check_only {
        println!("rdm {latest} is available (this is {CURRENT}). Run `rdm update` to install it.");
        return Ok(ExitCode::SUCCESS);
    }
    let exe = std::env::current_exe().context("finding this program")?;
    if built_from_source(&exe) {
        bail!(
            "rdm {latest} is available, but this rdm was built from source ({}).\n\
             Update the source and run install.cmd, or use the installed copy.",
            exe.display()
        );
    }
    let dir = exe.parent().context("this program has no folder")?.to_owned();
    let (rdm_asset, host_asset) = assets()?;
    let host = dir.join(if cfg!(windows) { "rdm-host.exe" } else { "rdm-host" });

    let (base, local) = base();
    let dl = downloader(local)?;
    eprintln!("Updating rdm {CURRENT} to {latest}...");
    let sums = fetch_text(&dl, &base, "SHA256SUMS.txt").await?;
    let tmp = tempdir()?;
    let mut swaps = Vec::new();
    for (asset, target) in [(rdm_asset, exe.clone()), (host_asset, host.clone())] {
        // Only update what is installed here.
        if target != exe && !target.exists() {
            continue;
        }
        let sum =
            sum_for(&sums, asset).with_context(|| format!("the release has no checksum for {asset}"))?;
        let file = fetch(&dl, &base, asset, &tmp.0, Some(sum)).await?;
        swaps.push((file, target));
    }
    // Everything is downloaded and verified before anything is replaced.
    for (file, target) in &swaps {
        swap_in(file, target)?;
        eprintln!("  updated {}", target.display());
    }
    println!("rdm is now {latest}.");
    if host.exists() {
        eprintln!(
            "The browser uses the new rdm-host the next time it starts it (restart the browser to do that now)."
        );
        eprintln!("The browser extension updates separately: get it from the same release.");
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        std::fs::write(&target, b"old").unwrap();
        for content in [&b"new"[..], &b"newer"[..]] {
            let new = d.path().join("download");
            std::fs::write(&new, content).unwrap();
            swap_in(&new, &target).unwrap();
            assert_eq!(std::fs::read(&target).unwrap(), content);
            assert!(!new.exists());
        }
        // Installing where nothing was before works too.
        let fresh = d.path().join("rdm-host.exe");
        let new = d.path().join("download");
        std::fs::write(&new, b"host").unwrap();
        swap_in(&new, &fresh).unwrap();
        assert_eq!(std::fs::read(&fresh).unwrap(), b"host");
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
}
