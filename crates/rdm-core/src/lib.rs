//! `rdm-core`: a segmented, resumable HTTP(S) download engine.
//!
//! The engine has no UI. It takes a [`Request`], does the work, and reports
//! through [`Event`]s on a channel.
//!
//! ```no_run
//! # async fn demo() -> Result<(), rdm_core::Error> {
//! use rdm_core::{Config, Downloader, Event, Request};
//! let dl = Downloader::new(Config::default())?;
//! let mut job = dl.start(Request::new("https://example.com/big.iso", "downloads"));
//! while let Some(ev) = job.events().recv().await {
//!     if let Event::Progress(p) = ev {
//!         println!("{} / {:?}", p.downloaded, p.total);
//!     }
//! }
//! let path = job.wait().await?;
//! # Ok(()) }
//! ```

pub mod error;
pub mod event;
pub mod files;
mod job;
pub mod net;
pub mod plan;
pub mod probe;
pub mod retry;
pub mod sink;
pub mod state;
mod worker;

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::future::BoxFuture;
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

pub use error::{Error, Result};
pub use event::{Event, Progress};
pub use net::{HostResolver, NetConfig, NetworkPolicy};
/// Re-exported so callers can build [`Request::headers`] without adding
/// `reqwest` themselves.
pub use reqwest::header;
pub use retry::Backoff;

/// Channel the engine sends events on.
pub type EventSender = mpsc::UnboundedSender<Event>;
pub type EventReceiver = mpsc::UnboundedReceiver<Event>;

/// Called when the server answers 401/403 mid-download (an expired signed
/// link). Returns a fresh URL for the same file, or `None` to give up.
pub type RefreshHook = Arc<dyn Fn() -> BoxFuture<'static, Option<String>> + Send + Sync>;

/// Engine-wide settings.
#[derive(Debug, Clone)]
pub struct Config {
    pub network: NetConfig,
    /// Connections a job starts with.
    pub connections: usize,
    /// Hard cap per job; also the adaptive controller's ceiling.
    pub max_connections: usize,
    /// Simultaneous connections to one host, across all jobs.
    pub per_host_connections: usize,
    /// Grow or shrink the connection count based on measured throughput.
    pub adaptive: bool,
    /// Split the largest remaining segment when a worker goes idle.
    pub work_stealing: bool,
    /// Smallest segment the planner or work stealing will create.
    pub min_segment_size: u64,
    /// Bytes buffered per worker before a positional write.
    pub write_buffer: usize,
    /// Drop a connection that delivers no bytes for this long.
    pub stall_timeout: Duration,
    pub backoff: Backoff,
    pub progress_interval: Duration,
    /// Save the state file at least this often...
    pub save_interval: Duration,
    /// ...or after this many new bytes, whichever comes first.
    pub save_every_bytes: u64,
    /// How often the adaptive controller re-evaluates.
    pub adapt_interval: Duration,
    /// Restart a segment running below `slow_factor` × median speed...
    pub slow_factor: f64,
    /// ...for this long.
    pub slow_window: Duration,
    pub max_file_size: Option<u64>,
    /// Refuse to start when the destination volume lacks space.
    pub check_disk_space: bool,
    /// Bytes per second across every job of this `Downloader`.
    pub global_rate_limit: Option<NonZeroU32>,
    /// How many times a job may start over because the file changed.
    pub max_source_restarts: u32,
    /// How many times the refresh hook may be called per job.
    pub max_url_refreshes: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            network: NetConfig::default(),
            connections: 4,
            max_connections: 16,
            per_host_connections: 8,
            adaptive: true,
            work_stealing: true,
            min_segment_size: 1 << 20,
            write_buffer: 256 << 10,
            stall_timeout: Duration::from_secs(30),
            backoff: Backoff::default(),
            progress_interval: Duration::from_millis(250),
            save_interval: Duration::from_secs(1),
            save_every_bytes: 4 << 20,
            adapt_interval: Duration::from_secs(2),
            slow_factor: 0.25,
            slow_window: Duration::from_secs(10),
            max_file_size: None,
            check_disk_space: true,
            global_rate_limit: None,
            max_source_restarts: 3,
            max_url_refreshes: 5,
        }
    }
}

/// One file to download.
#[derive(Clone)]
pub struct Request {
    pub url: String,
    pub dest_dir: PathBuf,
    /// Overrides the server-suggested name. Still sanitized.
    pub file_name: Option<String>,
    /// Expected SHA-256, hex.
    pub sha256: Option<String>,
    /// Overrides `Config::connections`.
    pub connections: Option<usize>,
    /// Lowers `Config::max_connections` for this job, and makes every job
    /// with a cap for the same site share it: two downloads capped at 2
    /// open 2 connections between them.
    pub max_connections: Option<usize>,
    /// Bytes per second for this job only.
    pub rate_limit: Option<NonZeroU32>,
    /// Fetch front to back so the file can be consumed while downloading.
    pub sequential: bool,
    pub refresh_url: Option<RefreshHook>,
    /// Extra request headers, such as the browser's `Cookie`, `Referer`, and
    /// `User-Agent` when a download is handed off from a browser. `Cookie`
    /// and `Authorization` are sent only to the origin of `url`, never to a
    /// host a redirect points at. Headers the engine controls (`Range`,
    /// `If-Range`, `Accept-Encoding`, `Host`, hop-by-hop, `Proxy-*`) are
    /// rejected with [`Error::InvalidHeader`]. Never written to the state file.
    pub headers: reqwest::header::HeaderMap,
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let url = url::Url::parse(&self.url)
            .map(|u| net::redact(&u))
            .unwrap_or_else(|_| "<invalid>".into());
        f.debug_struct("Request")
            .field("url", &url)
            .field("dest_dir", &self.dest_dir)
            .field("file_name", &self.file_name)
            .field("sequential", &self.sequential)
            .finish_non_exhaustive()
    }
}

impl Request {
    pub fn new(url: impl Into<String>, dest_dir: impl Into<PathBuf>) -> Self {
        Self {
            url: url.into(),
            dest_dir: dest_dir.into(),
            file_name: None,
            sha256: None,
            connections: None,
            max_connections: None,
            rate_limit: None,
            sequential: false,
            refresh_url: None,
            headers: reqwest::header::HeaderMap::new(),
        }
    }

    pub fn file_name(mut self, name: impl Into<String>) -> Self {
        self.file_name = Some(name.into());
        self
    }

    pub fn sha256(mut self, hex: impl Into<String>) -> Self {
        self.sha256 = Some(hex.into());
        self
    }

    pub fn connections(mut self, n: usize) -> Self {
        self.connections = Some(n);
        self
    }

    pub fn rate_limit(mut self, bytes_per_sec: NonZeroU32) -> Self {
        self.rate_limit = Some(bytes_per_sec);
        self
    }

    pub fn sequential(mut self, on: bool) -> Self {
        self.sequential = on;
        self
    }

    /// Adds a request header. See [`Request::headers`] for the rules.
    pub fn header(mut self, name: reqwest::header::HeaderName, value: reqwest::header::HeaderValue) -> Self {
        self.headers.append(name, value);
        self
    }

    pub fn refresh_url(mut self, hook: RefreshHook) -> Self {
        self.refresh_url = Some(hook);
        self
    }
}

const STOP_NONE: u8 = 0;
const STOP_PAUSE: u8 = 1;
const STOP_CANCEL: u8 = 2;

/// Pauses or cancels a running job. Cheap to clone.
#[derive(Clone, Default)]
pub struct JobControl {
    token: CancellationToken,
    mode: Arc<AtomicU8>,
    rate: Arc<worker::RateSlot>,
}

impl JobControl {
    pub fn new() -> Self {
        Self::default()
    }

    /// Changes the job's speed limit while it runs: bytes per second, or
    /// `None` for no limit. It takes effect within a fraction of a second
    /// and keeps every connection open. A job starts with its request's
    /// `rate_limit`, so call this after the job has started.
    pub fn set_rate_limit(&self, bytes_per_sec: Option<NonZeroU32>) {
        self.rate.set(bytes_per_sec);
    }

    /// Stops the job and keeps the partial file and state for a later resume.
    pub fn pause(&self) {
        let _ = self
            .mode
            .compare_exchange(STOP_NONE, STOP_PAUSE, Ordering::AcqRel, Ordering::Acquire);
        self.token.cancel();
    }

    /// Stops the job and deletes the partial file and state.
    pub fn cancel(&self) {
        self.mode.store(STOP_CANCEL, Ordering::Release);
        self.token.cancel();
    }

    pub(crate) fn is_cancel(&self) -> bool {
        self.mode.load(Ordering::Acquire) == STOP_CANCEL
    }

    pub(crate) fn token(&self) -> &CancellationToken {
        &self.token
    }
}

/// A running download.
pub struct Job {
    control: JobControl,
    events: EventReceiver,
    handle: JoinHandle<Result<PathBuf>>,
}

impl Job {
    pub fn control(&self) -> &JobControl {
        &self.control
    }

    pub fn events(&mut self) -> &mut EventReceiver {
        &mut self.events
    }

    /// Waits for the job to end. Returns the final path on success.
    pub async fn wait(self) -> Result<PathBuf> {
        self.handle
            .await
            .map_err(|e| Error::Internal(format!("job task failed: {e}")))?
    }

    pub fn into_parts(self) -> (JobControl, EventReceiver, JoinHandle<Result<PathBuf>>) {
        (self.control, self.events, self.handle)
    }
}

pub(crate) struct Inner {
    pub client: net::HttpClient,
    pub cfg: Config,
    hosts: Mutex<HashMap<String, Arc<Semaphore>>>,
    pub global_rate: Arc<worker::RateSlot>,
}

impl Inner {
    pub fn host_semaphore(&self, url: &url::Url, cap: Option<usize>) -> Arc<Semaphore> {
        let key = format!(
            "{}{}:{}",
            cap.map(|c| format!("{c}@")).unwrap_or_default(),
            url.host_str().unwrap_or(""),
            url.port_or_known_default().unwrap_or(0)
        );
        let mut hosts = self.hosts.lock().expect("hosts lock");
        hosts
            .entry(key)
            .or_insert_with(|| {
                let n = self.cfg.per_host_connections.min(cap.unwrap_or(usize::MAX));
                Arc::new(Semaphore::new(n.max(1)))
            })
            .clone()
    }
}

/// Runs downloads. Cheap to clone; clones share the HTTP connection pool,
/// per-host connection limits, and the global rate limit.
#[derive(Clone)]
pub struct Downloader {
    inner: Arc<Inner>,
}

impl Downloader {
    pub fn new(cfg: Config) -> Result<Self> {
        Self::with_resolver(cfg, Arc::new(net::SystemResolver))
    }

    /// Uses a custom DNS resolver. The network policy still applies to
    /// whatever it returns.
    pub fn with_resolver(cfg: Config, resolver: Arc<dyn HostResolver>) -> Result<Self> {
        let client = net::HttpClient::with_resolver(cfg.network.clone(), resolver)?;
        let global_rate = Arc::new(worker::RateSlot::default());
        global_rate.set(cfg.global_rate_limit);
        Ok(Self {
            inner: Arc::new(Inner {
                client,
                cfg,
                hosts: Mutex::new(HashMap::new()),
                global_rate,
            }),
        })
    }

    pub fn config(&self) -> &Config {
        &self.inner.cfg
    }

    /// Changes the limit shared by every job, including running ones: bytes
    /// per second, or `None` for no limit.
    pub fn set_global_rate_limit(&self, bytes_per_sec: Option<NonZeroU32>) {
        self.inner.global_rate.set(bytes_per_sec);
    }

    /// Starts a download on the current Tokio runtime.
    pub fn start(&self, req: Request) -> Job {
        let (tx, rx) = mpsc::unbounded_channel();
        let control = JobControl::new();
        let fut = self.clone().download(req, Some(tx), control.clone());
        Job {
            control,
            events: rx,
            handle: tokio::spawn(fut),
        }
    }

    /// Runs a download to completion in the calling task.
    pub async fn download(
        self,
        req: Request,
        events: Option<EventSender>,
        control: JobControl,
    ) -> Result<PathBuf> {
        job::run(self.inner, req, events, control).await
    }
}
