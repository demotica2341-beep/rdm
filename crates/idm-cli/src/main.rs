//! `idm`: a command-line front end for `idm-core`.

use std::io::Write;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::Parser;
use idm_core::{Config, Downloader, Error, Event, NetConfig, NetworkPolicy, Request};

/// Fast, resumable, segmented downloads.
///
/// Press Ctrl-C to pause; run the same command again to resume.
#[derive(Parser, Debug)]
#[command(name = "idm", version)]
struct Args {
    /// URL to download (http or https).
    url: String,

    /// Directory to save into.
    #[arg(short = 'o', long, default_value = ".")]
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

fn parse_rate(s: &str) -> Result<NonZeroU32, String> {
    let s = s.trim();
    let (num, mult) = match s.chars().last().map(|c| c.to_ascii_uppercase()) {
        Some('K') => (&s[..s.len() - 1], 1u64 << 10),
        Some('M') => (&s[..s.len() - 1], 1 << 20),
        Some('G') => (&s[..s.len() - 1], 1 << 30),
        _ => (s, 1),
    };
    let n: f64 = num.parse().map_err(|_| format!("invalid rate `{s}`"))?;
    let bytes = (n * mult as f64) as u64;
    u32::try_from(bytes)
        .ok()
        .and_then(NonZeroU32::new)
        .ok_or_else(|| format!("rate `{s}` must be between 1 byte/s and 4 GiB/s"))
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

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    if args.verbose > 0 {
        let level = if args.verbose == 1 {
            "idm_core=info"
        } else {
            "idm_core=debug"
        };
        tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new(level))
            .with_writer(std::io::stderr)
            .init();
    }
    match run(args).await {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: Args) -> Result<ExitCode> {
    if args.connections == 0 || args.max_connections == 0 {
        bail!("connection counts must be at least 1");
    }
    let cfg = Config {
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
        ..Config::default()
    };
    let dl = Downloader::new(cfg).context("could not set up the HTTP client")?;
    let mut req = Request::new(args.url.clone(), args.output_dir.clone())
        .connections(args.connections)
        .sequential(args.sequential);
    req.file_name = args.name.clone();
    req.sha256 = args.sha256.clone();
    req.rate_limit = args.limit;

    let job = dl.start(req);
    let (control, mut events, handle) = job.into_parts();

    let ctrl_c = control.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            ctrl_c.pause();
        }
    });

    let quiet = args.quiet;
    let mut last_draw = Instant::now() - Duration::from_secs(1);
    let mut stderr = std::io::stderr();
    while let Some(ev) = events.recv().await {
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
                let _ = write!(stderr, "\r{line:<78}");
                let _ = stderr.flush();
            }
            Event::Retrying {
                attempt,
                delay,
                reason,
            } => {
                let _ = writeln!(stderr, "\rretry {attempt} in {delay:.1?}: {reason:<50}");
            }
            Event::Restarted { reason } => {
                let _ = writeln!(stderr, "\rstarting over: {reason:<60}");
            }
            Event::FallbackSingleStream { reason } => {
                let _ = writeln!(stderr, "\rswitching to one connection: {reason:<50}");
            }
            Event::Finished { .. } | Event::Paused { .. } | Event::Cancelled | Event::Failed { .. } => {
                let _ = writeln!(stderr);
            }
            _ => {}
        }
    }

    match handle.await.context("download task crashed")? {
        Ok(path) => {
            println!("{}", path.display());
            Ok(ExitCode::SUCCESS)
        }
        Err(Error::Paused) => {
            eprintln!("Paused. Run the same command again to resume.");
            Ok(ExitCode::from(130))
        }
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
