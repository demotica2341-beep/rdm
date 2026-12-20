//! `rdm update`: replaces rdm with the latest release from GitHub. The work
//! is done by [`rdm_library::update`], which the download manager and the
//! browser host use too.

use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use rdm_library::update::{self, CURRENT};

pub use update::clean_up;

/// `rdm update [--check]`.
pub async fn run(check_only: bool) -> Result<ExitCode> {
    let Some(latest) = update::newer_version()
        .await
        .context("couldn't look for a newer rdm")?
    else {
        println!("rdm {CURRENT} is the latest version.");
        return Ok(ExitCode::SUCCESS);
    };
    if check_only {
        println!("rdm {latest} is available (this is {CURRENT}). Run `rdm update` to install it.");
        return Ok(ExitCode::SUCCESS);
    }
    let exe = std::env::current_exe().context("finding this program")?;
    if update::built_from_source(&exe) {
        bail!(
            "rdm {latest} is available, but this rdm was built from source ({}).\n\
             Update the source and run install.cmd, or use the installed copy.",
            exe.display()
        );
    }
    eprintln!("Updating rdm {CURRENT} to {latest}...");
    let done = update::install(&exe, &mut |line| eprintln!("  {line}")).await?;
    println!("rdm is now {latest}.");
    if done
        .programs
        .iter()
        .any(|p| p.file_stem().is_some_and(|s| s == "rdm-host"))
    {
        eprintln!(
            "The browser uses the new rdm-host the next time it starts it (restart the browser to do that now)."
        );
    }
    if !done.extensions.is_empty() {
        eprintln!("The browser extension reloads itself with the new files the next time it is idle.");
    }
    Ok(ExitCode::SUCCESS)
}
