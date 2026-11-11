//! The two things the host does on the desktop: show the system folder
//! window, and open the rdm download manager in a terminal.
//!
//! Both are behind function types so tests can replace them.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};

/// Shows a folder window starting at the given folder. `None` if the user
/// cancelled it.
pub type FolderPicker = Arc<dyn Fn(Option<PathBuf>) -> Option<PathBuf> + Send + Sync>;

/// Opens the download manager.
pub type TuiLauncher = Arc<dyn Fn() -> Result<()> + Send + Sync>;

/// Chrome passes `--parent-window=<HWND>` to hosts on Windows: the browser
/// window that started us. Dialogs parented to it open in front of it.
pub fn parent_window(args: &[String]) -> Option<isize> {
    args.iter()
        .find_map(|a| a.strip_prefix("--parent-window="))
        .and_then(|v| v.parse().ok())
        .filter(|&h: &isize| h != 0)
}

/// The real folder window.
pub fn folder_picker(parent: Option<isize>) -> FolderPicker {
    Arc::new(move |start| pick_folder(parent, start))
}

#[cfg(windows)]
fn pick_folder(parent: Option<isize>, start: Option<PathBuf>) -> Option<PathBuf> {
    let mut d = rfd::FileDialog::new().set_title("Choose a folder for rdm downloads");
    if let Some(s) = start.filter(|s| s.is_dir()) {
        d = d.set_directory(s);
    }
    if let Some(h) = parent {
        d = d.set_parent(&win::Parent(h));
    }
    d.pick_folder()
}

#[cfg(not(windows))]
fn pick_folder(_parent: Option<isize>, start: Option<PathBuf>) -> Option<PathBuf> {
    // zenity is on most Linux desktops; without it there is no window.
    let mut c = std::process::Command::new("zenity");
    c.args([
        "--file-selection",
        "--directory",
        "--title=Choose a folder for rdm downloads",
    ]);
    if let Some(s) = start {
        c.arg(format!("--filename={}/", s.display()));
    }
    let out = c.stderr(std::process::Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!s.is_empty()).then(|| PathBuf::from(s))
}

#[cfg(windows)]
mod win {
    use std::num::NonZeroIsize;

    use raw_window_handle::{
        DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
        Win32WindowHandle, WindowHandle, WindowsDisplayHandle,
    };

    /// The browser window, as a parent for the folder window.
    pub struct Parent(pub isize);

    impl HasWindowHandle for Parent {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            let h = NonZeroIsize::new(self.0).ok_or(HandleError::Unavailable)?;
            let raw = RawWindowHandle::Win32(Win32WindowHandle::new(h));
            // SAFETY: the handle is the browser window Chrome gave us; it
            // outlives the modal folder window, which is all it is used for.
            Ok(unsafe { WindowHandle::borrow_raw(raw) })
        }
    }

    impl HasDisplayHandle for Parent {
        fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
            let raw = RawDisplayHandle::Windows(WindowsDisplayHandle::new());
            // SAFETY: Windows has a single display connection; nothing to keep alive.
            Ok(unsafe { DisplayHandle::borrow_raw(raw) })
        }
    }
}

/// `rdm.exe` next to this program, as `install.cmd` lays them out.
pub fn rdm_exe() -> Result<PathBuf> {
    let me = std::env::current_exe().context("finding this program")?;
    let exe = me.with_file_name(if cfg!(windows) { "rdm.exe" } else { "rdm" });
    if !exe.exists() {
        bail!(
            "{} not found next to rdm-host; run install.cmd so both are installed together",
            exe.display()
        );
    }
    Ok(exe)
}

/// The real launcher: `rdm` in a new terminal window.
pub fn tui_launcher() -> TuiLauncher {
    Arc::new(|| launch(&rdm_exe()?))
}

#[cfg(windows)]
fn launch(exe: &Path) -> Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    // `start` opens a new console window (Windows Terminal, if that is the
    // default terminal) with its own input and output. The host's own
    // stdin/stdout are the browser's pipe and must not be passed on.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let dir = exe.parent().unwrap_or(Path::new("."));
    Command::new("cmd")
        .raw_arg(format!(
            "/c start \"rdm\" /d \"{}\" \"{}\"",
            dir.display(),
            exe.display()
        ))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .context("opening a terminal window")?;
    Ok(())
}

#[cfg(not(windows))]
fn launch(exe: &Path) -> Result<()> {
    use std::process::{Command, Stdio};
    for term in ["x-terminal-emulator", "gnome-terminal", "konsole", "xterm"] {
        let mut c = Command::new(term);
        if term == "gnome-terminal" {
            c.arg("--");
        } else {
            c.arg("-e");
        }
        let started = c
            .arg(exe)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if started.is_ok() {
            return Ok(());
        }
    }
    bail!("no terminal program found to open rdm in")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_window_from_chrome_args() {
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            parent_window(&args(&["chrome-extension://x/", "--parent-window=1234"])),
            Some(1234)
        );
        assert_eq!(
            parent_window(&args(&["chrome-extension://x/", "--parent-window=0"])),
            None
        );
        assert_eq!(parent_window(&args(&["chrome-extension://x/"])), None);
    }
}
