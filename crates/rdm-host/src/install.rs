//! Registers the host with Chromium-based browsers and Firefox for the
//! current user.
//!
//! The browser finds a host by name through a small JSON manifest. On Windows
//! a registry value points at the manifest; on Linux the manifest sits in a
//! per-browser folder. The manifest names the executable and the extension
//! IDs allowed to start it. The browser refuses every other extension.
//!
//! Firefox uses the same idea with a different manifest: it lists allowed
//! extensions by ID (`allowed_extensions`) where Chromium lists origins
//! (`allowed_origins`), so it gets a manifest file of its own.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::config::{self, HostConfig};

/// The name the extension passes to `chrome.runtime.connectNative`.
pub const HOST_NAME: &str = "com.rdm.host";

/// ID of the extension in `extension/`, fixed by the public key in its
/// manifest. Loading it unpacked from any folder gives this ID.
pub const DEFAULT_EXTENSION_ID: &str = "pknafknpfgklbjopbclhcoadpjdkpngi";

/// ID of the extension in Firefox, set in `manifest.firefox.json`.
pub const FIREFOX_EXTENSION_ID: &str = "rdm@rdm-downloader";

/// Chrome extension IDs are 32 letters from `a` to `p`.
pub fn valid_extension_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b))
}

/// The manifest Firefox reads for `exe`.
pub fn firefox_manifest(exe: &Path) -> serde_json::Value {
    serde_json::json!({
        "name": HOST_NAME,
        "description": "rdm download engine",
        "path": exe,
        "type": "stdio",
        "allowed_extensions": [FIREFOX_EXTENSION_ID],
    })
}

/// Linux: where Firefox looks for the manifest, under the home folder.
pub fn linux_firefox_manifest_path(home: &Path) -> PathBuf {
    home.join(".mozilla")
        .join("native-messaging-hosts")
        .join(format!("{HOST_NAME}.json"))
}

#[cfg(windows)]
const FIREFOX_REGISTRY_KEY: &str = r"Software\Mozilla\NativeMessagingHosts";

/// The manifest for `exe`, allowing only `ids`.
pub fn manifest(exe: &Path, ids: &[String]) -> serde_json::Value {
    serde_json::json!({
        "name": HOST_NAME,
        "description": "rdm download engine",
        "path": exe,
        "type": "stdio",
        "allowed_origins": ids.iter().map(|i| format!("chrome-extension://{i}/")).collect::<Vec<_>>(),
    })
}

/// Linux: one manifest per browser whose config folder exists, and Chrome's
/// if none do.
pub fn linux_manifest_paths(config_dir: &Path) -> Vec<PathBuf> {
    const BROWSERS: &[&str] = &[
        "google-chrome",
        "chromium",
        "microsoft-edge",
        "BraveSoftware/Brave-Browser",
    ];
    let mut out: Vec<PathBuf> = BROWSERS
        .iter()
        .map(|b| config_dir.join(b))
        .filter(|d| d.is_dir())
        .collect();
    if out.is_empty() {
        out.push(config_dir.join(BROWSERS[0]));
    }
    out.into_iter()
        .map(|d| d.join("NativeMessagingHosts").join(format!("{HOST_NAME}.json")))
        .collect()
}

#[cfg(windows)]
const REGISTRY_KEYS: &[(&str, &str)] = &[
    ("Chrome and Brave", r"Software\Google\Chrome\NativeMessagingHosts"),
    ("Edge", r"Software\Microsoft\Edge\NativeMessagingHosts"),
    ("Chromium", r"Software\Chromium\NativeMessagingHosts"),
];

fn write_json(path: &Path, value: &serde_json::Value) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(value).expect("json");
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

/// Installs for `exe` and returns what was done, one line per step.
pub fn install(exe: &Path, ids: &[String]) -> Result<Vec<String>> {
    if let Some(bad) = ids.iter().find(|i| !valid_extension_id(i)) {
        bail!("`{bad}` is not a Chrome extension ID (32 letters a to p)");
    }
    let exe = exe
        .canonicalize()
        .with_context(|| format!("finding {}", exe.display()))?;
    // Chrome on Windows does not understand `\\?\` paths.
    let exe = PathBuf::from(exe.display().to_string().trim_start_matches(r"\\?\"));
    let m = manifest(&exe, ids);
    let mut done = Vec::new();

    #[cfg(windows)]
    {
        use winreg::RegKey;
        use winreg::enums::HKEY_CURRENT_USER;
        let dir = dirs::data_local_dir()
            .context("no local app data folder")?
            .join("rdm");
        let path = dir.join(format!("{HOST_NAME}.json"));
        write_json(&path, &m)?;
        done.push(format!("wrote manifest {}", path.display()));
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        for (browser, base) in REGISTRY_KEYS {
            let key = format!(r"{base}\{HOST_NAME}");
            let (k, _) = hkcu
                .create_subkey(&key)
                .with_context(|| format!("creating HKCU\\{key}"))?;
            k.set_value("", &path.display().to_string())
                .with_context(|| format!("setting HKCU\\{key}"))?;
            done.push(format!("registered for {browser} (HKCU\\{key})"));
        }
        // Firefox: its own manifest file and registry key.
        let fx_path = dir.join(format!("{HOST_NAME}.firefox.json"));
        write_json(&fx_path, &firefox_manifest(&exe))?;
        let key = format!(r"{FIREFOX_REGISTRY_KEY}\{HOST_NAME}");
        let (k, _) = hkcu
            .create_subkey(&key)
            .with_context(|| format!("creating HKCU\\{key}"))?;
        k.set_value("", &fx_path.display().to_string())
            .with_context(|| format!("setting HKCU\\{key}"))?;
        done.push(format!("registered for Firefox (HKCU\\{key})"));
    }
    #[cfg(not(windows))]
    {
        let base = dirs::config_dir().context("no config folder")?;
        for path in linux_manifest_paths(&base) {
            write_json(&path, &m)?;
            done.push(format!("wrote manifest {}", path.display()));
        }
        if let Some(home) = dirs::home_dir() {
            let path = linux_firefox_manifest_path(&home);
            write_json(&path, &firefox_manifest(&exe))?;
            done.push(format!("wrote Firefox manifest {}", path.display()));
        }
    }

    if let Some(cfg) = config::default_path() {
        if cfg.exists() {
            done.push(format!("kept existing settings {}", cfg.display()));
        } else {
            let value = serde_json::to_value(HostConfig::default()).expect("json");
            write_json(&cfg, &value)?;
            done.push(format!("wrote default settings {}", cfg.display()));
        }
    }
    Ok(done)
}

/// Removes what [`install`] registered. Leaves the settings file.
pub fn uninstall() -> Result<Vec<String>> {
    let mut done = Vec::new();
    let mut remove = |p: PathBuf| match std::fs::remove_file(&p) {
        Ok(()) => done.push(format!("removed {}", p.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => done.push(format!("could not remove {}: {e}", p.display())),
    };
    #[cfg(windows)]
    {
        if let Some(d) = dirs::data_local_dir() {
            remove(d.join("rdm").join(format!("{HOST_NAME}.json")));
            remove(d.join("rdm").join(format!("{HOST_NAME}.firefox.json")));
        }
        use winreg::RegKey;
        use winreg::enums::HKEY_CURRENT_USER;
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        for (browser, base) in REGISTRY_KEYS {
            if hkcu.delete_subkey(format!(r"{base}\{HOST_NAME}")).is_ok() {
                done.push(format!("unregistered from {browser}"));
            }
        }
        if hkcu
            .delete_subkey(format!(r"{FIREFOX_REGISTRY_KEY}\{HOST_NAME}"))
            .is_ok()
        {
            done.push("unregistered from Firefox".to_owned());
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(base) = dirs::config_dir() {
            for p in linux_manifest_paths(&base) {
                remove(p);
            }
        }
        if let Some(home) = dirs::home_dir() {
            remove(linux_firefox_manifest_path(&home));
        }
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_ids() {
        assert!(valid_extension_id(DEFAULT_EXTENSION_ID));
        assert!(!valid_extension_id("pknafknpfgklbjopbclhcoadpjdkpng"));
        assert!(!valid_extension_id("zknafknpfgklbjopbclhcoadpjdkpngi"));
        assert!(!valid_extension_id("PKNAFKNPFGKLBJOPBCLHCOADPJDKPNGI"));
    }

    #[test]
    fn manifest_shape() {
        let m = manifest(Path::new("/opt/rdm-host"), &[DEFAULT_EXTENSION_ID.to_owned()]);
        assert_eq!(m["name"], HOST_NAME);
        assert_eq!(m["type"], "stdio");
        assert_eq!(m["path"], "/opt/rdm-host");
        assert_eq!(
            m["allowed_origins"],
            serde_json::json!([format!("chrome-extension://{DEFAULT_EXTENSION_ID}/")])
        );
    }

    #[test]
    fn firefox_manifest_lists_the_extension_by_id() {
        let m = firefox_manifest(Path::new("/opt/rdm-host"));
        assert_eq!(m["name"], HOST_NAME);
        assert_eq!(m["allowed_extensions"], serde_json::json!([FIREFOX_EXTENSION_ID]));
        // Firefox rejects a manifest with Chromium's key.
        assert!(m.get("allowed_origins").is_none());
        assert_eq!(
            linux_firefox_manifest_path(Path::new("/home/me")),
            Path::new("/home/me/.mozilla/native-messaging-hosts/com.rdm.host.json")
        );
    }

    #[test]
    fn linux_paths_follow_installed_browsers() {
        let d = tempfile::tempdir().unwrap();
        let only_chrome = linux_manifest_paths(d.path());
        assert_eq!(
            only_chrome,
            vec![
                d.path()
                    .join("google-chrome/NativeMessagingHosts/com.rdm.host.json")
            ]
        );
        std::fs::create_dir_all(d.path().join("chromium")).unwrap();
        std::fs::create_dir_all(d.path().join("microsoft-edge")).unwrap();
        let both = linux_manifest_paths(d.path());
        assert_eq!(both.len(), 2);
        assert!(both[0].starts_with(d.path().join("chromium")));
        assert!(both[1].starts_with(d.path().join("microsoft-edge")));
    }
}
