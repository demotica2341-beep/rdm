//! `rdm-host`: started by the browser, or run by hand to install.
//!
//! ```text
//! rdm-host install [--extension-id <ID>]...   register with Chrome, Edge, Chromium, Brave
//! rdm-host uninstall
//! ```
//!
//! Anything else (the browser passes the caller's origin, and on Windows a
//! `--parent-window` handle) runs a messaging session on stdin/stdout.

use std::io::IsTerminal;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use rdm_host::install::{self, DEFAULT_EXTENSION_ID};
use rdm_host::{HostConfig, config};

const USAGE: &str = "\
rdm-host: lets the rdm browser extension hand downloads to rdm.

Usage:
  rdm-host install [--extension-id <ID>]...   register for the current user
  rdm-host uninstall                          remove the registration

The browser starts rdm-host itself; you do not run it directly.
Without --extension-id, the bundled extension's ID is allowed.
Settings: ";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("rdm-host: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> String {
    let cfg = config::path()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    format!("{USAGE}{cfg}")
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("install") => {
            let ids = extension_ids(&args[1..])?;
            let exe = std::env::current_exe().context("finding this program")?;
            for line in install::install(&exe, &ids)? {
                println!("{line}");
            }
            println!("Allowed extension IDs: {}", ids.join(", "));
            Ok(())
        }
        Some("uninstall") => {
            for line in install::uninstall()? {
                println!("{line}");
            }
            Ok(())
        }
        Some("-h" | "--help" | "help") => {
            println!("{}", usage());
            Ok(())
        }
        Some("-V" | "--version") => {
            println!("rdm-host {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        // Someone double-clicked it or ran it in a terminal.
        None if std::io::stdin().is_terminal() => {
            println!("{}", usage());
            Ok(())
        }
        _ => host(),
    }
}

fn extension_ids(args: &[String]) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--extension-id" => ids.push(it.next().context("--extension-id needs a value")?.clone()),
            other => bail!("unknown option `{other}`\n\n{}", usage()),
        }
    }
    if ids.is_empty() {
        ids.push(DEFAULT_EXTENSION_ID.to_owned());
    }
    Ok(ids)
}

/// A connection to the background service, if the user turned it on. When
/// it can't be reached, downloads run here, as without it.
async fn service(env: &rdm_host::HostEnv, parent: Option<isize>) -> Option<rdm_host::relay::Client> {
    let lib = env.library.clone()?;
    if lib.prefs().service != Some(true) && !lib.service_running() {
        return None;
    }
    let connect = async {
        let l = lib.clone();
        tokio::task::spawn_blocking(move || l.start_service(&rdm_host::system::rdm_exe()?)).await??;
        rdm_host::relay::connect(&lib, parent).await
    };
    match connect.await {
        Ok(c) => Some(c),
        Err(e) => {
            tracing::warn!(error = %format!("{e:#}"), "running downloads without the background service");
            None
        }
    }
}

fn host() -> Result<()> {
    // stdout carries the protocol, so logs go to stderr only. Chrome shows
    // them when started with --enable-logging.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("RDM_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();
    let cfg = HostConfig::load()?;
    // Chrome names its window so the folder window can open in front of it.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rt = tokio::runtime::Runtime::new()?;
    let parent = rdm_host::system::parent_window(&args);
    rt.block_on(async {
        let env = rdm_host::HostEnv::system(parent);
        if let Some(service) = service(&env, parent).await {
            let r = rdm_host::relay::relay(tokio::io::stdin(), tokio::io::stdout(), service).await;
            tracing::info!(?r, "relay ended");
            // Not a return: that would wait for the thread reading stdin.
            // When the service stops, this must end for the browser to
            // notice and connect again.
            std::process::exit(0);
        }
        rdm_host::serve_with(
            tokio::io::stdin(),
            tokio::io::stdout(),
            cfg,
            env,
            rdm_core::Downloader::new,
        )
        .await
    })
}
