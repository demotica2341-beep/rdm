//! `rdm`: a command-line front end for `rdm-core`.

use std::io::{IsTerminal, Write};
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::Parser;
use rdm_core::{Config, Downloader, Error, Event, NetConfig, NetworkPolicy, Request};

pub(crate) use rdm_library as library;
pub(crate) use rdm_library::rate::parse_rate;
mod batch;
mod daemon;
mod tui;
mod update;

use library::{Busy, Library, Options, Tracker};

/// Fast, resumable, segmented downloads.
///
/// Press Ctrl-C to pause; run the same command again to resume. If the link
/// expired meanwhile, run it with a fresh link from the website: the download
/// continues where it stopped.
///
/// Run `rdm` without a URL to open the download manager, which lists every
/// download and can pause, resume, and give a download a new link.
#[derive(clap::Subcommand, Debug)]
enum Cmd {
    /// Update rdm to the latest release.
    ///
    /// Downloads the new programs, checks them against the release's
    /// SHA-256 sums, and replaces the installed ones.
    Update {
        /// Only say whether a newer version exists.
        #[arg(long)]
        check: bool,
    },
    /// Run downloads in the background, with every window closed.
    ///
    /// `rdm daemon` starts the service. The manager and the browser use it
    /// from then on, until `rdm daemon stop`.
    Daemon {
        #[command(subcommand)]
        action: Option<daemon::DaemonCmd>,
    },
}

#[derive(Parser, Debug)]
#[command(name = "rdm", version)]
pub(crate) struct Args {
    /// URLs to download (http or https). Omit them to open the download
    /// manager.
    #[arg(value_name = "URL")]
    urls: Vec<String>,

    /// Also download the links in this file, one a line (`-` reads them
    /// from standard input). Lines starting with # are skipped.
    #[arg(short = 'i', long, value_name = "FILE")]
    input: Option<PathBuf>,

    /// With several links: how many download at once (0 for all).
    #[arg(short = 'j', long, value_name = "N")]
    jobs: Option<usize>,

    /// Hand the links to the background service and return at once.
    #[arg(short = 'b', long)]
    background: bool,

    #[command(subcommand)]
    command: Option<Cmd>,

    /// Folder to save into, or a full file path such as D:\Games\setup.rar.
    #[arg(
        short = 'o',
        long,
        visible_alias = "output",
        aliases = ["dir", "path"],
        short_alias = 'd',
        default_value = "."
    )]
    output_dir: PathBuf,

    /// File name to use instead of the server's suggestion.
    #[arg(short = 'n', long)]
    name: Option<String>,

    /// Connections to start with.
    #[arg(short = 'c', long, default_value_t = 4)]
    connections: usize,

    /// Upper bound on connections (the adaptive controller may grow to this).
    #[arg(long, default_value_t = 16)]
    max_connections: usize,

    /// Expected SHA-256 (hex). The file is kept only if it matches.
    #[arg(long)]
    sha256: Option<String>,

    /// Speed limit, e.g. 500K, 2M, 1G (bytes per second).
    #[arg(long, value_parser = parse_rate)]
    limit: Option<NonZeroU32>,

    /// Download front to back so the file can be played while downloading.
    #[arg(long)]
    sequential: bool,

    /// Keep the connection count fixed.
    #[arg(long)]
    no_adaptive: bool,

    /// Do not split remaining work between idle connections.
    #[arg(long)]
    no_steal: bool,

    /// Allow loopback and private-network addresses (off by default).
    #[arg(long)]
    allow_private: bool,

    /// Seconds without data before a connection is dropped and retried.
    #[arg(long, default_value_t = 30)]
    stall_timeout: u64,

    /// Minutes to keep retrying when the network is down (no connection,
    /// stalled, cut off) before giving up. Progress is kept either way.
    #[arg(long, default_value_t = 30)]
    retry_for: u64,

    /// Refuse files larger than this many bytes.
    #[arg(long)]
    max_size: Option<u64>,

    /// No progress output.
    #[arg(short, long)]
    quiet: bool,

    /// Log engine activity to stderr (repeat for more).
    #[arg(short, long, action = clap::ArgAction::Count)]
    verbose: u8,
}

fn human(bytes: f64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = bytes;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{v:.0} {}", UNITS[i])
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

fn eta(secs: f64) -> String {
    if !secs.is_finite() || secs > 359_999.0 {
        return "--".into();
    }
    let s = secs as u64;
    match (s / 3600, (s % 3600) / 60, s % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m{s:02}s"),
        (h, m, _) => format!("{h}h{m:02}m"),
    }
}

/// Waits until the window is closed, or the user logs off or shuts down.
/// Windows then gives a program about five seconds to finish.
async fn closing() {
    #[cfg(windows)]
    {
        use tokio::signal::windows::{ctrl_close, ctrl_logoff, ctrl_shutdown};
        if let (Ok(mut close), Ok(mut logoff), Ok(mut shutdown)) =
            (ctrl_close(), ctrl_logoff(), ctrl_shutdown())
        {
            tokio::select! {
                _ = close.recv() => return,
                _ = logoff.recv() => return,
                _ = shutdown.recv() => return,
            }
        }
    }
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let (Ok(mut hangup), Ok(mut term)) =
            (signal(SignalKind::hangup()), signal(SignalKind::terminate()))
        {
            tokio::select! {
                _ = hangup.recv() => return,
                _ = term.recv() => return,
            }
        }
    }
    std::future::pending().await
}

/// Ctrl-C, or [`closing`].
async fn stop_asked() {
    tokio::select! {
        Ok(()) = tokio::signal::ctrl_c() => {}
        _ = closing() => {}
    }
}

/// The service has no window, so its warnings go to `service.log` in the
/// settings folder. Starts a new file once it is large, keeping the last.
fn service_log() -> Option<std::fs::File> {
    let path = library::Library::open().ok()?.dir().join("service.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 512 * 1024) {
        let _ = std::fs::rename(&path, path.with_extension("log.old"));
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()
}

#[tokio::main]
async fn main() -> ExitCode {
    // Before parsing: `--version` and `--help` exit inside the parser.
    update::clean_up();
    let args = Args::parse_from(repair_args(std::env::args_os().collect()));
    if args.verbose > 0 {
        let level = if args.verbose == 1 {
            "rdm_core=info"
        } else {
            "rdm_core=debug"
        };
        tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new(level))
            .with_writer(std::io::stderr)
            .init();
    } else if matches!(
        args.command,
        Some(Cmd::Daemon {
            action: Some(daemon::DaemonCmd::Run)
        })
    ) && !std::io::stderr().is_terminal()
        && let Some(file) = service_log()
    {
        tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new("warn"))
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(file))
            .init();
    }
    // The manager needs a terminal; from a script, a missing URL is a mistake.
    if args.urls.is_empty()
        && args.input.is_none()
        && args.command.is_none()
        && !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal())
    {
        use clap::CommandFactory;
        Args::command()
            .error(
                clap::error::ErrorKind::MissingRequiredArgument,
                "no URL given (run `rdm` in a terminal to open the download manager)",
            )
            .exit();
    }
    let result = match &args.command {
        Some(Cmd::Update { check }) => update::run(*check).await,
        Some(Cmd::Daemon { action }) => daemon::command(action.clone()).await,
        None if args.urls.is_empty() && args.input.is_none() => {
            tui::run(args).await.map(|()| ExitCode::SUCCESS)
        }
        None => download(args).await,
    };
    library::notify::flush();
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// Engine settings from the command line.
pub(crate) fn engine_config(args: &Args) -> Result<Config> {
    if args.connections == 0 || args.max_connections == 0 {
        bail!("connection counts must be at least 1");
    }
    Ok(Config {
        network: NetConfig {
            policy: if args.allow_private {
                NetworkPolicy::AllowPrivate
            } else {
                NetworkPolicy::PublicOnly
            },
            ..NetConfig::default()
        },
        connections: args.connections.min(args.max_connections),
        max_connections: args.max_connections,
        adaptive: !args.no_adaptive,
        work_stealing: !args.no_steal,
        stall_timeout: Duration::from_secs(args.stall_timeout.max(1)),
        max_file_size: args.max_size,
        backoff: rdm_core::Backoff {
            network_retry_for: Duration::from_secs(args.retry_for.saturating_mul(60)),
            ..rdm_core::Backoff::default()
        },
        ..Config::default()
    })
}

/// `rdm URL…` and `rdm -i FILE`.
async fn download(mut args: Args) -> Result<ExitCode> {
    let mut urls = std::mem::take(&mut args.urls);
    if let Some(file) = &args.input {
        urls.extend(batch::read_links(file)?);
    }
    let mut seen = std::collections::HashSet::new();
    urls.retain(|u| seen.insert(u.clone()));
    if urls.len() == 1 && !args.background {
        return run(args, urls.remove(0)).await;
    }
    let one = urls.len() == 1;
    if !one && (args.name.is_some() || args.sha256.is_some()) {
        bail!("--name and --sha256 are for a single link");
    }
    let lib = Library::open()?;
    let sites = lib.load_sites()?;
    let dl = Downloader::new(engine_config(&args)?).context("could not set up the HTTP client")?;
    let mut links = Vec::new();
    for url in urls {
        let site = sites.for_url(&url);
        let (dir, name) = target(&args, &site, one);
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("cannot use download folder {}", dir.display()))?;
        let options = options(&args, &site);
        let entry = library::Entry {
            options: options.clone(),
            file_name: name,
            ..library::Entry::new(url, std::path::absolute(&dir).unwrap_or(dir))
        };
        links.push(batch::Link {
            req: entry.request(&sites, args.connections),
            options,
        });
    }
    if args.background {
        if args.allow_private {
            bail!(
                "the background service takes that setting from host.json (\"allowPrivate\"), not --allow-private"
            );
        }
        let n = links.len();
        daemon::turn_on(&lib, &std::env::current_exe()?)?;
        daemon::enqueue(
            &lib,
            links
                .into_iter()
                .map(|l| (l.req.url, l.req.dest_dir, l.req.file_name, l.options))
                .collect(),
        )?;
        println!("{n} link(s) handed to the rdm service. `rdm` shows how they are doing.");
        return Ok(ExitCode::SUCCESS);
    }
    let at_once = args
        .jobs
        .or(lib.prefs().max_active)
        .unwrap_or(tui::DEFAULT_MAX_ACTIVE);
    batch::run(&dl, Some(&lib), links, at_once, args.quiet).await
}

/// The folder and file name for a link: what the command line says, else
/// the site's folder.
fn target(args: &Args, site: &library::sites::Site, one: bool) -> (PathBuf, Option<String>) {
    let here = args.output_dir == std::path::Path::new(".");
    match &site.dir {
        Some(d) if here => (d.clone(), args.name.clone()),
        _ if one => split_output(&args.output_dir, args.name.clone()),
        _ => (args.output_dir.clone(), None),
    }
}

fn options(args: &Args, site: &library::sites::Site) -> Options {
    Options {
        connections: Some(args.connections),
        limit: args.limit.map(NonZeroU32::get).or(site.limit),
        sequential: args.sequential,
        sha256: args.sha256.clone(),
    }
}

async fn run(args: Args, url: String) -> Result<ExitCode> {
    let dl = Downloader::new(engine_config(&args)?).context("could not set up the HTTP client")?;
    let lib = Library::open();
    let site = match &lib {
        Ok(l) => l.load_sites()?.for_url(&url),
        Err(_) => Default::default(),
    };
    let (dir, name) = target(&args, &site, true);
    if name.is_some() && args.name.is_none() && !args.quiet {
        eprintln!(
            "Saving as {} in {}",
            name.as_deref().unwrap_or_default(),
            dir.display()
        );
    }
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot use download folder {}", dir.display()))?;
    let dir = std::path::absolute(&dir).unwrap_or(dir);
    let mut req = Request::new(url.clone(), &dir)
        .connections(args.connections)
        .sequential(args.sequential);
    req.file_name = name.clone();
    req.sha256 = args.sha256.clone();
    let options = options(&args, &site);
    req.rate_limit = options.limit.and_then(NonZeroU32::new);
    site.cap(&mut req);

    // Record the download so the manager can resume it later. The list is a
    // convenience: if it can't be used, the download still runs.
    let tracker = match lib.and_then(|lib| Tracker::begin(&lib, &url, &dir, name.as_deref(), options)) {
        Ok(t) => Some(t),
        Err(e) if e.is::<Busy>() => bail!("{e}"),
        Err(e) => {
            eprintln!("warning: not saved in the download list: {e:#}");
            None
        }
    };

    let job = dl.start(req);
    let (control, mut events, handle) = job.into_parts();
    let mut busy = false;

    let ctrl_c = control.clone();
    tokio::spawn(async move {
        stop_asked().await;
        ctrl_c.pause();
    });

    let quiet = args.quiet;
    let mut last_draw = Instant::now() - Duration::from_secs(1);
    let mut stderr = std::io::stderr();
    while let Some(ev) = events.recv().await {
        if let (Event::Started { file_name, total, .. }, Some(t)) = (&ev, &tracker)
            && let Err(e) = t.started(file_name, *total)
        {
            if e.is::<Busy>() {
                // An older entry for this file is running in another window.
                busy = true;
                control.pause();
                continue;
            }
            eprintln!("warning: download list: {e:#}");
        }
        if quiet {
            continue;
        }
        match ev {
            Event::Started {
                file_name,
                total,
                resumed_from,
                ranges,
                ..
            } => {
                let size = total
                    .map(|t| human(t as f64))
                    .unwrap_or_else(|| "unknown size".into());
                let _ = writeln!(stderr, "Downloading {file_name} ({size})");
                if resumed_from > 0 {
                    let _ = writeln!(stderr, "Resuming from {}", human(resumed_from as f64));
                }
                if !ranges {
                    let _ = writeln!(
                        stderr,
                        "Server does not support ranges: one connection, no resume"
                    );
                }
            }
            Event::Progress(p) => {
                if last_draw.elapsed() < Duration::from_millis(200) {
                    continue;
                }
                last_draw = Instant::now();
                let line = match p.total {
                    Some(t) if t > 0 => {
                        let pct = p.downloaded as f64 * 100.0 / t as f64;
                        let left = (t.saturating_sub(p.downloaded)) as f64 / p.bytes_per_sec;
                        format!(
                            "{pct:5.1}%  {} / {}  {}/s  {} conn  ETA {}",
                            human(p.downloaded as f64),
                            human(t as f64),
                            human(p.bytes_per_sec),
                            p.connections,
                            eta(left)
                        )
                    }
                    _ => format!("{}  {}/s", human(p.downloaded as f64), human(p.bytes_per_sec)),
                };
                let _ = write!(stderr, "\r{}", fit_line(&line, term_width()));
                let _ = stderr.flush();
            }
            Event::Retrying {
                attempt,
                delay,
                reason,
            } => {
                if attempt <= 2 {
                    clear_line(&mut stderr);
                    let _ = writeln!(stderr, "retry {attempt} in {delay:.1?}: {reason}");
                } else {
                    // A long outage retries many times on every connection:
                    // keep it to one line that updates in place.
                    let line = format!("waiting to retry (try {attempt}, next in {delay:.0?}): {reason}");
                    let _ = write!(stderr, "\r{}", fit_line(&line, term_width()));
                    let _ = stderr.flush();
                }
            }
            Event::Restarted { reason } => {
                clear_line(&mut stderr);
                let _ = writeln!(stderr, "starting over: {reason}");
            }
            Event::FallbackSingleStream { reason } => {
                clear_line(&mut stderr);
                let _ = writeln!(stderr, "switching to one connection: {reason}");
            }
            Event::Finished { .. } | Event::Paused { .. } | Event::Cancelled | Event::Failed { .. } => {
                let _ = writeln!(stderr);
            }
            _ => {}
        }
    }

    let result = handle.await.context("download task crashed")?;
    if busy {
        bail!("{Busy}");
    }
    if let Some(t) = tracker {
        let id = t.id;
        t.finish(&result);
        // A typo'd link or an unreachable host: nothing was saved, and the
        // error is on screen, so don't keep it in the list. (An expired link
        // is kept: it can be continued with a new one.)
        if let Ok(lib) = Library::open() {
            let _ = lib.update(|l| l.drop_if_never_started(id));
        }
    }
    match result {
        Ok(path) => {
            println!("{}", path.display());
            Ok(ExitCode::SUCCESS)
        }
        Err(Error::Paused) => {
            eprintln!("Paused. Run the same command again to resume.");
            Ok(ExitCode::from(130))
        }
        // The engine's message already includes its cause; anyhow's `{:#}`
        // would print the cause a second time.
        Err(e @ Error::LinkExpired(_)) => Err(anyhow::anyhow!(
            "{e}\n\nThe link has probably expired. Your progress is kept. Get a new \
             link from the website and run the same command with it, or run `rdm` \
             and type `/link <#> <new link>`."
        )),
        Err(e) => Err(anyhow::anyhow!("{e}")),
    }
}

/// Undoes a Windows PowerShell 5.1 quoting bug.
///
/// PowerShell 5.1 passes `-o "D:\My Downloads\"` to programs as
/// `"D:\My Downloads\"`, and Windows argument parsing reads the final `\"` as
/// an escaped quote. The program then gets one argument,
/// `D:\My Downloads" --next -args`, which swallows every option after it.
/// Windows paths and well-formed URLs never contain `"`, so an argument that
/// does is split back apart at the quote.
fn repair_args(args: Vec<std::ffi::OsString>) -> Vec<std::ffi::OsString> {
    let args = if cfg!(windows) { repair_quoted(args) } else { args };
    join_spaced_values(args)
}

/// Options whose value is a path or file name, which often contains spaces.
const PATH_LONG: &[&str] = &["--output-dir", "--output", "--dir", "--path", "--name", "--input"];
const PATH_SHORT: &[&str] = &["-o", "-d", "-n", "-i"];

/// Rejoins a path that was split because it was not quoted.
///
/// `-o E:\New folder` reaches us as `-o`, `E:\New`, `folder`. rdm's
/// positional arguments are URLs, which always contain `://`, so words that
/// follow a path option and are neither an option nor a URL belong to the
/// path. They are joined back with single spaces.
fn join_spaced_values(args: Vec<std::ffi::OsString>) -> Vec<std::ffi::OsString> {
    let is_word = |a: &std::ffi::OsString| {
        a.to_str()
            .is_some_and(|s| !s.is_empty() && !s.starts_with('-') && !s.contains("://"))
    };
    let mut out: Vec<std::ffi::OsString> = Vec::with_capacity(args.len());
    let mut it = args.into_iter().peekable();
    while let Some(a) = it.next() {
        let s = a.to_str().unwrap_or_default();
        // `-o VALUE` / `--output VALUE`: the value is the next argument.
        let separate = PATH_SHORT.contains(&s) || PATH_LONG.contains(&s);
        // `--output=VALUE` / `-oVALUE`: the value is attached.
        let attached = PATH_LONG
            .iter()
            .any(|l| s.strip_prefix(l).is_some_and(|rest| rest.starts_with('=')))
            || PATH_SHORT
                .iter()
                .any(|o| s.len() > o.len() && s.starts_with(o) && !s.starts_with("--"));
        if separate {
            out.push(a);
            let Some(first) = it.next() else { break };
            let mut value = first.to_string_lossy().into_owned();
            while let Some(w) = it.next_if(is_word) {
                value.push(' ');
                value.push_str(&w.to_string_lossy());
            }
            out.push(value.into());
        } else if attached {
            let mut value = s.to_owned();
            while let Some(w) = it.next_if(is_word) {
                value.push(' ');
                value.push_str(&w.to_string_lossy());
            }
            out.push(value.into());
        } else {
            out.push(a);
        }
    }
    out
}

fn repair_quoted(args: Vec<std::ffi::OsString>) -> Vec<std::ffi::OsString> {
    let mut out = Vec::with_capacity(args.len());
    for a in args {
        match a.to_str().and_then(|s| s.split_once('"')) {
            Some((head, tail)) => {
                let head = head.trim_end_matches(['\\', '/']);
                if !head.is_empty() {
                    out.push(head.into());
                }
                out.extend(tail.split_whitespace().map(Into::into));
            }
            None => out.push(a),
        }
    }
    out
}

/// Splits `-o` into a folder and an optional file name.
///
/// `-o D:\Games\setup.rar` means "save as setup.rar in D:\Games" when that
/// path is an existing file, or does not exist and ends in a file extension.
/// An existing folder, a path ending in a separator, or an explicit `-n` all
/// mean a folder.
fn split_output(o: &std::path::Path, name: Option<String>) -> (PathBuf, Option<String>) {
    let as_dir = (o.to_path_buf(), name.clone());
    if name.is_some() || o.is_dir() {
        return as_dir;
    }
    let raw = o.as_os_str().to_string_lossy();
    if raw.ends_with(['\\', '/']) {
        return as_dir;
    }
    let Some(file) = o.file_name().and_then(|f| f.to_str()) else {
        return as_dir;
    };
    let has_ext = std::path::Path::new(file)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            (1..=5).contains(&e.len())
                && e.chars().all(|c| c.is_ascii_alphanumeric())
                && e.chars().any(|c| c.is_ascii_alphabetic())
        });
    if o.is_file() || (!o.exists() && has_ext) {
        let parent = match o.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => PathBuf::from("."),
        };
        return (parent, Some(file.to_owned()));
    }
    as_dir
}

/// Columns of the terminal stderr is attached to, or 80 if it isn't one.
/// Asked on every redraw so resizing the window is picked up.
fn term_width() -> usize {
    terminal_size::terminal_size_of(std::io::stderr())
        .map(|(w, _)| w.0 as usize)
        .filter(|&w| w > 0)
        .unwrap_or(80)
}

/// Pads or cuts `line` to exactly one column less than `width`.
///
/// The progress line is redrawn in place with `\r`. If it reached the last
/// column it would wrap, `\r` would return only to the start of the wrapped
/// row, and every update would land on a new row.
fn fit_line(line: &str, width: usize) -> String {
    let max = width.saturating_sub(1).max(1);
    let cut: String = line.chars().take(max).collect();
    format!("{cut:<max$}")
}

/// Blanks the progress line so a message can be printed in its place.
fn clear_line(w: &mut impl Write) {
    let _ = write!(w, "\r{}\r", fit_line("", term_width()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_line_never_reaches_the_last_column() {
        let line = " 40.1%  4.0 MiB / 10.0 MiB  3.4 MiB/s  7 conn  ETA 1s";
        for width in [1, 2, 10, 40, 54, 55, 77, 78, 80, 200] {
            let out = fit_line(line, width);
            assert_eq!(
                out.chars().count(),
                width.saturating_sub(1).max(1),
                "width {width}"
            );
        }
        assert!(fit_line(line, 200).starts_with(line));
        assert_eq!(fit_line(line, 11), " 40.1%  4.");
        // Padding erases what a longer previous line left behind.
        assert_eq!(fit_line("ab", 6), "ab   ");
    }

    fn os(v: &[&str]) -> Vec<std::ffi::OsString> {
        v.iter().map(Into::into).collect()
    }

    #[test]
    fn powershell_trailing_backslash_quote_is_repaired() {
        // What PowerShell 5.1 delivers for: rdm URL -o "D:\My Dl\" -c 8 -q
        let got = repair_quoted(os(&["rdm", "URL", "-o", "D:\\My Dl\" -c 8 -q"]));
        assert_eq!(got, os(&["rdm", "URL", "-o", "D:\\My Dl", "-c", "8", "-q"]));
        // ...and when -o is last.
        let got = repair_quoted(os(&["rdm", "URL", "-o", "D:\\My Dl\""]));
        assert_eq!(got, os(&["rdm", "URL", "-o", "D:\\My Dl"]));
        // Normal arguments are untouched.
        let normal = os(&["rdm", "https://x/a b?q=1", "-o", "D:\\My Dl"]);
        assert_eq!(repair_quoted(normal.clone()), normal);
    }

    #[test]
    fn unquoted_paths_with_spaces_are_rejoined() {
        let url = "https://x/d?v=1";
        // The exact command from the bug report.
        assert_eq!(
            join_spaced_values(os(&["rdm", url, "--limit", "2M", "-o", "E:\\New", "folder"])),
            os(&["rdm", url, "--limit", "2M", "-o", "E:\\New folder"])
        );
        // Several words, then more options and the URL.
        assert_eq!(
            join_spaced_values(os(&["rdm", "-o", "D:\\My", "Big", "Games", "-c", "8", url])),
            os(&["rdm", "-o", "D:\\My Big Games", "-c", "8", url])
        );
        // Attached forms and file names.
        assert_eq!(
            join_spaced_values(os(&["rdm", url, "--output=E:\\New", "folder"])),
            os(&["rdm", url, "--output=E:\\New folder"])
        );
        assert_eq!(
            join_spaced_values(os(&["rdm", url, "-n", "Holiday", "Photos", "2026.zip", "-q"])),
            os(&["rdm", url, "-n", "Holiday Photos 2026.zip", "-q"])
        );
        // Already quoted, or no spaces: unchanged.
        let ok = os(&["rdm", url, "-o", "E:\\New folder", "-c", "4"]);
        assert_eq!(join_spaced_values(ok.clone()), ok);
        // A stray word after a non-path option is still an error for clap.
        let stray = os(&["rdm", url, "--limit", "2M", "oops"]);
        assert_eq!(join_spaced_values(stray.clone()), stray);
        // And the joined result parses.
        let a = Args::try_parse_from(join_spaced_values(os(&[
            "rdm", url, "--limit", "2M", "-o", "E:\\New", "folder",
        ])))
        .unwrap();
        assert_eq!(a.output_dir, PathBuf::from("E:\\New folder"));
        assert_eq!(a.urls, [url]);
        // Several links, some after a path.
        let a = Args::try_parse_from(join_spaced_values(os(&[
            "rdm",
            url,
            "-i",
            "my",
            "links.txt",
            "https://y/z",
            "-j",
            "5",
        ])))
        .unwrap();
        assert_eq!(a.urls, [url, "https://y/z"]);
        assert_eq!(a.input, Some("my links.txt".into()));
        let a = Args::try_parse_from(["rdm", "daemon", "autostart", "on"]).unwrap();
        assert!(matches!(a.command, Some(Cmd::Daemon { .. })));
        assert!(matches!(
            Args::try_parse_from(["rdm", "update"]).unwrap().command,
            Some(Cmd::Update { check: false })
        ));
    }

    #[test]
    fn output_can_be_a_file_path() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        // Folder, existing or not.
        assert_eq!(split_output(p, None), (p.to_path_buf(), None));
        let newdir = p.join("Games");
        assert_eq!(split_output(&newdir, None), (newdir.clone(), None));
        // Not-yet-existing file path with an extension.
        let f = p.join("Games").join("setup.rar");
        assert_eq!(
            split_output(&f, None),
            (p.join("Games"), Some("setup.rar".into()))
        );
        // Existing file.
        std::fs::write(p.join("old.iso"), b"x").unwrap();
        assert_eq!(
            split_output(&p.join("old.iso"), None),
            (p.to_path_buf(), Some("old.iso".into()))
        );
        // Existing folder whose name has a dot stays a folder.
        std::fs::create_dir(p.join("v1.zip")).unwrap();
        assert_eq!(split_output(&p.join("v1.zip"), None), (p.join("v1.zip"), None));
        // Trailing separator, version-like names and -n mean a folder.
        let slash = PathBuf::from(format!("{}\\", p.join("x.rar").display()));
        assert_eq!(split_output(&slash, None).1, None);
        assert_eq!(split_output(&p.join("tools-1.2"), None).1, None);
        assert_eq!(
            split_output(&f, Some("n.bin".into())),
            (f.clone(), Some("n.bin".into()))
        );
        // Bare file name means the current folder.
        assert_eq!(
            split_output(std::path::Path::new("a.zip"), None),
            (PathBuf::from("."), Some("a.zip".into()))
        );
    }

    #[test]
    fn rates() {
        assert_eq!(parse_rate("500K").unwrap().get(), 500 * 1024);
        assert_eq!(parse_rate("1.5m").unwrap().get(), (1.5 * 1048576.0) as u32);
        assert_eq!(parse_rate("100").unwrap().get(), 100);
        assert!(parse_rate("0").is_err());
        assert!(parse_rate("8G").is_err());
        assert!(parse_rate("fast").is_err());
    }

    #[test]
    fn formatting() {
        assert_eq!(human(512.0), "512 B");
        assert_eq!(human(1536.0), "1.5 KiB");
        assert_eq!(eta(75.0), "1m15s");
        assert_eq!(eta(f64::INFINITY), "--");
    }
}
