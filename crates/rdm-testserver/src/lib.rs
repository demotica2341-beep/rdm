//! A scriptable HTTP server for testing and benchmarking the downloader.
//!
//! File bytes are generated on the fly from `(seed, offset)`, so tests can use
//! gigabyte files without storing fixtures, and any byte range can be
//! produced and checked independently.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, Response, StatusCode, header};
use axum::routing::get;
use bytes::Bytes;
use sha2::{Digest, Sha256};

/// How the server treats `Range` requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeMode {
    /// Honors ranges correctly.
    Normal,
    /// Always 200, no `Accept-Ranges`.
    None,
    /// Sends `Accept-Ranges: bytes` but always answers 200 with the full body.
    ClaimsButIgnores,
    /// Answers the `bytes=0-0` probe with a valid 206, then ignores every
    /// other range with a full 200.
    Lying,
}

/// What the server does. Change it while running through
/// [`TestServer::update`].
#[derive(Debug, Clone)]
pub struct Behavior {
    pub size: u64,
    /// Content version. Bytes and the ETag change when this changes.
    pub version: u64,
    pub ranges: RangeMode,
    pub etag: bool,
    /// Send the ETag as a weak one (`W/"..."`).
    pub weak_etag: bool,
    /// Serve the range asked for whatever `If-Range` says.
    pub ignore_if_range: bool,
    pub last_modified: bool,
    /// Omit `Content-Length` and use chunked encoding (full responses only).
    pub chunked: bool,
    /// Honor ranges but never reveal the total size: `Content-Range` says
    /// `/*` and no response carries `Content-Length`.
    pub hide_total: bool,
    /// Bytes per second per response.
    pub throttle: Option<u64>,
    /// Bytes per second shared by all responses (a saturated link).
    pub total_throttle: Option<u64>,
    /// Bytes per second, cycling per response, for uneven connections.
    pub uneven: Vec<u64>,
    /// Drop the connection at a random point in the first N body responses.
    pub drop_first: usize,
    /// Send a `Content-Range` that does not match the request (start off by
    /// one) on the first N non-probe partial responses. The body is correct.
    pub bad_range_first: usize,
    /// Stop sending (but keep the connection open) after this many bytes in
    /// the first N body responses.
    pub stall_first: usize,
    pub stall_after: u64,
    /// Answer 429 to requests whose index (0 = first) is in this range.
    pub too_many: std::ops::Range<usize>,
    pub retry_after_secs: u64,
    /// Answer 503 to every Nth request.
    pub unavailable_every: Option<usize>,
    pub content_disposition: Option<String>,
    /// If set, `?token=` must match, else 403.
    pub token: Option<String>,
    /// If set, the `Cookie` header must equal this, else 403.
    pub require_cookie: Option<String>,
    /// A network outage: every body in progress and every new one is cut
    /// off at once, for as long as this is set.
    pub offline: bool,
}

impl Default for Behavior {
    fn default() -> Self {
        Self {
            size: 1 << 20,
            version: 1,
            ranges: RangeMode::Normal,
            etag: true,
            weak_etag: false,
            ignore_if_range: false,
            last_modified: true,
            chunked: false,
            hide_total: false,
            throttle: None,
            total_throttle: None,
            uneven: Vec::new(),
            drop_first: 0,
            bad_range_first: 0,
            stall_first: 0,
            stall_after: 0,
            too_many: 0..0,
            retry_after_secs: 1,
            unavailable_every: None,
            content_disposition: None,
            token: None,
            require_cookie: None,
            offline: false,
        }
    }
}

impl Behavior {
    pub fn sized(size: u64) -> Self {
        Self {
            size,
            ..Self::default()
        }
    }

    fn seed(&self) -> u64 {
        self.version.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ self.size
    }

    pub fn etag_value(&self) -> String {
        let weak = if self.weak_etag { "W/" } else { "" };
        format!("{weak}\"v{}-{}\"", self.version, self.size)
    }

    pub fn last_modified_value(&self) -> String {
        let t = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + self.version * 60);
        httpdate::fmt_http_date(t)
    }

    /// SHA-256 of the current content, hex.
    pub fn sha256(&self) -> String {
        sha256_hex(self.seed(), self.size)
    }

    /// The bytes `[offset, offset + len)` of the current content.
    pub fn bytes(&self, offset: u64, len: usize) -> Vec<u8> {
        let mut v = vec![0; len];
        fill(self.seed(), offset, &mut v);
        v
    }
}

fn splitmix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// Fills `buf` with content bytes starting at `offset`.
pub fn fill(seed: u64, offset: u64, buf: &mut [u8]) {
    let mut pos = offset;
    let mut i = 0;
    while i < buf.len() {
        let word = splitmix(seed ^ (pos / 8)).to_le_bytes();
        let within = (pos % 8) as usize;
        let n = (8 - within).min(buf.len() - i);
        buf[i..i + n].copy_from_slice(&word[within..within + n]);
        i += n;
        pos += n as u64;
    }
}

pub fn sha256_hex(seed: u64, size: u64) -> String {
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut pos = 0;
    while pos < size {
        let n = (size - pos).min(buf.len() as u64) as usize;
        fill(seed, pos, &mut buf[..n]);
        h.update(&buf[..n]);
        pos += n as u64;
    }
    hex::encode(h.finalize())
}

/// Request counters, readable by tests.
#[derive(Debug, Default)]
pub struct Stats {
    pub requests: AtomicUsize,
    pub body_responses: AtomicUsize,
    pub partial_responses: AtomicUsize,
    pub full_responses: AtomicUsize,
    pub active: AtomicUsize,
    pub max_active: AtomicUsize,
    /// Partial responses sent with a deliberately wrong `Content-Range`.
    pub bad_ranges: AtomicUsize,
    /// File requests that carried a `Cookie` header.
    pub with_cookie: AtomicUsize,
    /// File requests that carried a `Referer` header.
    pub with_referer: AtomicUsize,
}

struct Shared {
    behavior: Mutex<Behavior>,
    stats: Stats,
    started: tokio::time::Instant,
    total_sent: std::sync::atomic::AtomicU64,
}

pub struct TestServer {
    pub addr: SocketAddr,
    shared: Arc<Shared>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl TestServer {
    /// Starts on a random loopback port.
    pub async fn start(b: Behavior) -> Self {
        Self::bind("127.0.0.1:0".parse().unwrap(), b).await
    }

    pub async fn bind(addr: SocketAddr, b: Behavior) -> Self {
        let shared = Arc::new(Shared {
            behavior: Mutex::new(b),
            stats: Stats::default(),
            started: tokio::time::Instant::now(),
            total_sent: std::sync::atomic::AtomicU64::new(0),
        });
        let app = Router::new()
            .route("/file", get(file))
            .route("/file/{*name}", get(file))
            .route("/redirect/{n}", get(redirect_chain))
            .route("/redirect-to", get(redirect_to))
            .with_state(shared.clone());
        let listener = tokio::net::TcpListener::bind(addr).await.expect("bind");
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        });
        Self { addr, shared, task }
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    pub fn file_url(&self) -> String {
        self.url("/file")
    }

    pub fn behavior(&self) -> Behavior {
        self.shared.behavior.lock().unwrap().clone()
    }

    pub fn update(&self, f: impl FnOnce(&mut Behavior)) {
        f(&mut self.shared.behavior.lock().unwrap());
    }

    pub fn stats(&self) -> &Stats {
        &self.shared.stats
    }

    pub fn sha256(&self) -> String {
        self.behavior().sha256()
    }
}

fn query_param(q: &Option<String>, key: &str) -> Option<String> {
    q.as_deref()?.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then(|| v.to_owned())
    })
}

fn parse_range(h: &HeaderMap, size: u64) -> Option<Result<(u64, u64), ()>> {
    let v = h.get(header::RANGE)?.to_str().ok()?;
    let spec = v.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None; // multipart ranges unsupported: serve full
    }
    let (a, b) = spec.split_once('-')?;
    let parsed = if a.is_empty() {
        let n: u64 = b.parse().ok()?;
        Some((size.saturating_sub(n), size.saturating_sub(1)))
    } else {
        let start: u64 = a.parse().ok()?;
        let end = if b.is_empty() {
            size.saturating_sub(1)
        } else {
            b.parse::<u64>().ok()?.min(size.saturating_sub(1))
        };
        Some((start, end))
    };
    match parsed {
        Some((s, e)) if s < size && s <= e => Some(Ok((s, e))),
        _ => Some(Err(())),
    }
}

/// Decrements the active-connection counter when the body is dropped.
struct ActiveGuard(Arc<Shared>);
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.stats.active.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn file(
    State(sh): State<Arc<Shared>>,
    name: Option<Path<String>>,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
    headers: HeaderMap,
) -> Response<Body> {
    let _ = name;
    let idx = sh.stats.requests.fetch_add(1, Ordering::SeqCst);
    let b = sh.behavior.lock().unwrap().clone();

    let cookie = headers.get(header::COOKIE).and_then(|v| v.to_str().ok());
    if cookie.is_some() {
        sh.stats.with_cookie.fetch_add(1, Ordering::SeqCst);
    }
    if headers.contains_key(header::REFERER) {
        sh.stats.with_referer.fetch_add(1, Ordering::SeqCst);
    }
    if let Some(tok) = &b.token
        && query_param(&query, "token").as_deref() != Some(tok)
    {
        return status(StatusCode::FORBIDDEN);
    }
    if let Some(want) = &b.require_cookie
        && cookie != Some(want.as_str())
    {
        return status(StatusCode::FORBIDDEN);
    }
    if b.too_many.contains(&idx) {
        let mut r = status(StatusCode::TOO_MANY_REQUESTS);
        r.headers_mut().insert(
            header::RETRY_AFTER,
            b.retry_after_secs.to_string().parse().unwrap(),
        );
        return r;
    }
    if let Some(n) = b.unavailable_every
        && n > 0
        && idx % n == n - 1
    {
        return status(StatusCode::SERVICE_UNAVAILABLE);
    }

    let size = b.size;
    let etag = b.etag_value();
    let lm = b.last_modified_value();
    let mut range = parse_range(&headers, size);
    // If-Range: serve the range only if the validator still matches.
    if let Some(ir) = headers.get(header::IF_RANGE).and_then(|v| v.to_str().ok()) {
        let ok = (b.etag && ir == etag) || (b.last_modified && ir == lm);
        if !ok && !b.ignore_if_range {
            range = None;
        }
    }
    let is_probe = matches!(range, Some(Ok((0, 0))));
    let honor = match b.ranges {
        RangeMode::Normal => true,
        RangeMode::None | RangeMode::ClaimsButIgnores => false,
        RangeMode::Lying => is_probe,
    };
    if !honor {
        range = None;
    }

    let mut builder = Response::builder();
    {
        let h = builder.headers_mut().unwrap();
        if b.etag {
            h.insert(header::ETAG, etag.parse().unwrap());
        }
        if b.last_modified {
            h.insert(header::LAST_MODIFIED, lm.parse().unwrap());
        }
        if matches!(
            b.ranges,
            RangeMode::Normal | RangeMode::ClaimsButIgnores | RangeMode::Lying
        ) {
            h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        }
        if let Some(cd) = &b.content_disposition
            && let Ok(v) = HeaderValue::from_str(cd)
        {
            h.insert(header::CONTENT_DISPOSITION, v);
        }
    }

    let (start, end_incl, code) = match range {
        Some(Ok((s, e))) => (s, e, StatusCode::PARTIAL_CONTENT),
        Some(Err(())) => {
            return builder
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{size}"))
                .body(Body::empty())
                .unwrap();
        }
        None if size == 0 => (0, 0, StatusCode::OK),
        None => (0, size - 1, StatusCode::OK),
    };
    let len = if size == 0 { 0 } else { end_incl - start + 1 };
    builder = builder.status(code);
    if code == StatusCode::PARTIAL_CONTENT {
        let lie = !is_probe
            && end_incl > start
            && sh.stats.bad_ranges.load(Ordering::SeqCst) < b.bad_range_first
            && sh.stats.bad_ranges.fetch_add(1, Ordering::SeqCst) < b.bad_range_first;
        let shown_start = if lie { start + 1 } else { start };
        builder = builder.header(
            header::CONTENT_RANGE,
            if b.hide_total {
                format!("bytes {shown_start}-{end_incl}/*")
            } else {
                format!("bytes {shown_start}-{end_incl}/{size}")
            },
        );
        sh.stats.partial_responses.fetch_add(1, Ordering::SeqCst);
    } else {
        sh.stats.full_responses.fetch_add(1, Ordering::SeqCst);
    }
    if !b.hide_total && !(b.chunked && code == StatusCode::OK) {
        builder = builder.header(header::CONTENT_LENGTH, len);
    }
    if len == 0 {
        return builder.body(Body::empty()).unwrap();
    }

    let body_idx = if is_probe {
        usize::MAX
    } else {
        sh.stats.body_responses.fetch_add(1, Ordering::SeqCst)
    };
    let speed = if !b.uneven.is_empty() && body_idx != usize::MAX {
        Some(b.uneven[body_idx % b.uneven.len()])
    } else {
        b.throttle
    };
    let drop_at = (body_idx < b.drop_first).then(|| {
        // Deterministic "random" point in the body.
        let r = splitmix(body_idx as u64 ^ 0xD0D0);
        1 + r % len.max(2).saturating_sub(1)
    });
    let stall_at = (body_idx < b.stall_first).then_some(b.stall_after.min(len.saturating_sub(1)));

    let now = sh.stats.active.fetch_add(1, Ordering::SeqCst) + 1;
    sh.stats.max_active.fetch_max(now, Ordering::SeqCst);
    let guard = ActiveGuard(sh.clone());
    let seed = b.seed();
    let total_throttle = b.total_throttle.filter(|&t| t > 0);
    let link = sh.clone();

    let stream = futures::stream::unfold(
        (start, 0u64, tokio::time::Instant::now(), guard),
        move |(pos, sent, t0, guard)| {
            let link = link.clone();
            async move {
                if sent >= len {
                    return None;
                }
                if link.behavior.lock().unwrap().offline {
                    let e: Result<Bytes, std::io::Error> = Err(std::io::Error::other("offline"));
                    return Some((e, (pos, len, t0, guard)));
                }
                if let Some(at) = stall_at
                    && sent >= at
                {
                    futures::future::pending::<()>().await;
                }
                if let Some(at) = drop_at
                    && sent >= at
                {
                    let e: Result<Bytes, std::io::Error> = Err(std::io::Error::other("dropped"));
                    return Some((e, (pos, len, t0, guard)));
                }
                let mut n = (len - sent).min(16 * 1024);
                if let Some(at) = stall_at.filter(|&a| a > sent) {
                    n = n.min(at - sent);
                }
                if let Some(at) = drop_at.filter(|&a| a > sent) {
                    n = n.min(at - sent);
                }
                let mut buf = vec![0u8; n as usize];
                fill(seed, pos, &mut buf);
                if let Some(bps) = speed.filter(|&s| s > 0) {
                    let due = t0 + Duration::from_secs_f64((sent + n) as f64 / bps as f64);
                    tokio::time::sleep_until(due).await;
                }
                if let Some(bps) = total_throttle {
                    let total = link.total_sent.fetch_add(n, Ordering::SeqCst) + n;
                    let due = link.started + Duration::from_secs_f64(total as f64 / bps as f64);
                    tokio::time::sleep_until(due).await;
                }
                Some((Ok(Bytes::from(buf)), (pos + n, sent + n, t0, guard)))
            }
        },
    );
    builder.body(Body::from_stream(stream)).unwrap()
}

fn status(code: StatusCode) -> Response<Body> {
    Response::builder().status(code).body(Body::empty()).unwrap()
}

async fn redirect_chain(Path(n): Path<u32>) -> Response<Body> {
    let to = if n == 0 {
        "/file".to_owned()
    } else {
        format!("/redirect/{}", n - 1)
    };
    Response::builder()
        .status(StatusCode::FOUND)
        .header(header::LOCATION, to)
        .body(Body::empty())
        .unwrap()
}

async fn redirect_to(
    axum::extract::RawQuery(query): axum::extract::RawQuery,
) -> Result<Response<Body>, Infallible> {
    let to = query_param(&query, "url").unwrap_or_else(|| "/file".into());
    Ok(Response::builder()
        .status(StatusCode::FOUND)
        .header(header::LOCATION, to)
        .body(Body::empty())
        .unwrap())
}
