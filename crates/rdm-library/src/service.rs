//! The background service (`rdm daemon`), as other rdm programs see it.
//!
//! The service runs the queue in the saved list and the browser's downloads,
//! so they carry on with every window and the browser closed. Programs reach
//! it in two ways:
//!
//! - The manager puts downloads in the queue and leaves [`crate::Control`]
//!   requests, like it does for the browser host. Progress comes back in
//!   `live.json`.
//! - `rdm-host` passes the browser's messages on over a pipe
//!   ([`Library::service_address`]), because they hold login cookies, which
//!   are never written to disk.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::{Claim, Library};

/// Progress of one download the service runs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Live {
    pub downloaded: u64,
    pub total: Option<u64>,
    pub speed: f64,
    pub connections: usize,
    /// The latest retry message.
    pub note: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Address {
    address: String,
}

impl Library {
    /// Marks this process as the service. `None` if one is running.
    pub fn claim_service(&self) -> Result<Option<Claim>> {
        self.claim_file("service.lock")
    }

    pub fn service_running(&self) -> bool {
        matches!(self.claim_service(), Ok(None))
    }

    /// Where the service listens for the browser host. The address is new
    /// and unguessable each time the service starts, and is kept in the
    /// user's private settings folder.
    pub fn service_address(&self) -> Option<String> {
        if !self.service_running() {
            return None;
        }
        let b = std::fs::read(self.dir().join("service.json")).ok()?;
        serde_json::from_slice::<Address>(&b).ok().map(|a| a.address)
    }

    pub fn set_service_address(&self, address: &str) -> Result<()> {
        self.write_json(
            "service.json",
            &Address {
                address: address.to_owned(),
            },
        )
    }

    pub fn save_live(&self, live: &HashMap<u64, Live>) -> Result<()> {
        // Twice a second, and worthless after a restart: no need to make
        // the disk flush it.
        let tmp = self.dir().join("live.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(live)?)?;
        Ok(std::fs::rename(&tmp, self.dir().join("live.json"))?)
    }

    /// What the service is doing right now; empty when none runs.
    pub fn live(&self) -> HashMap<u64, Live> {
        if !self.service_running() {
            return HashMap::new();
        }
        std::fs::read(self.dir().join("live.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// Starts the service from the program `rdm`, unless one runs, and
    /// waits until it is up.
    pub fn start_service(&self, rdm: &Path) -> Result<()> {
        if self.service_running() {
            return Ok(());
        }
        spawn(rdm).with_context(|| format!("starting {}", rdm.display()))?;
        let until = Instant::now() + Duration::from_secs(8);
        while Instant::now() < until {
            if self.service_address().is_some() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        anyhow::bail!("the background service didn't start; `rdm daemon run` shows why")
    }
}

/// Starts `rdm daemon run` with no window, outliving this program.
pub fn spawn(rdm: &Path) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    let command = || {
        let mut c = Command::new(rdm);
        c.args(["daemon", "run"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(dir) = rdm.parent().filter(|d| d.is_dir()) {
            c.current_dir(dir);
        }
        c
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        keep_own_pipes();
        let quiet = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP;
        // Browsers and terminals may run us in a job that ends every program
        // in it. Leaving it isn't always allowed; then stay.
        command()
            .creation_flags(quiet | CREATE_BREAKAWAY_FROM_JOB)
            .spawn()
            .or_else(|_| command().creation_flags(quiet).spawn())?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let mut child = command().process_group(0).spawn()?;
        // Collect its exit status, so it doesn't linger as a zombie.
        std::thread::spawn(move || child.wait());
    }
    Ok(())
}

/// Stops the service from inheriting this program's stdin and stdout. For
/// `rdm-host` those are the browser's pipe, which must close when the host
/// exits, not when the service does.
#[cfg(windows)]
fn keep_own_pipes() {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    for h in [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ] {
        if !h.is_null() {
            // SAFETY: a standard handle of this process; only the flag that
            // passes it on to child processes changes.
            unsafe { SetHandleInformation(h as _, HANDLE_FLAG_INHERIT, 0) };
        }
    }
}

/// Starting the service when the user logs in.
pub mod autostart {
    use super::*;

    #[cfg(windows)]
    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    #[cfg(windows)]
    const NAME: &str = "rdm";

    #[cfg(windows)]
    pub fn set(rdm: Option<&Path>) -> Result<()> {
        let (key, _) = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
            .create_subkey(RUN)
            .context("opening the list of startup programs")?;
        match rdm {
            Some(exe) => key.set_value(NAME, &format!("\"{}\" daemon start", exe.display()))?,
            None => match key.delete_value(NAME) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            },
        }
        Ok(())
    }

    #[cfg(windows)]
    pub fn is_on() -> bool {
        winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
            .open_subkey(RUN)
            .and_then(|k| k.get_value::<String, _>(NAME))
            .is_ok()
    }

    #[cfg(not(windows))]
    fn file() -> Result<std::path::PathBuf> {
        Ok(dirs::config_dir()
            .context("no settings folder for this user")?
            .join("autostart")
            .join("rdm.desktop"))
    }

    #[cfg(not(windows))]
    pub fn set(rdm: Option<&Path>) -> Result<()> {
        let path = file()?;
        match rdm {
            Some(exe) => {
                std::fs::create_dir_all(path.parent().expect("has a folder"))?;
                std::fs::write(
                    &path,
                    format!(
                        "[Desktop Entry]\nType=Application\nName=rdm\nExec=\"{}\" daemon start\nNoDisplay=true\n",
                        exe.display()
                    ),
                )?;
            }
            None => match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            },
        }
        Ok(())
    }

    #[cfg(not(windows))]
    pub fn is_on() -> bool {
        file().is_ok_and(|f| f.exists())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_and_address_count_only_while_the_service_runs() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::at(d.path().into()).unwrap();
        let live = HashMap::from([(
            3,
            Live {
                downloaded: 5,
                connections: 2,
                ..Live::default()
            },
        )]);
        lib.save_live(&live).unwrap();
        lib.set_service_address("x").unwrap();
        assert!(lib.live().is_empty());
        assert_eq!(lib.service_address(), None);
        let claim = lib.claim_service().unwrap().unwrap();
        assert!(lib.claim_service().unwrap().is_none());
        assert_eq!(lib.live(), live);
        assert_eq!(lib.service_address().as_deref(), Some("x"));
        drop(claim);
        assert!(!lib.service_running());
    }
}
