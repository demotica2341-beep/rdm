//! SSRF and path-traversal protections, end to end.

mod common;

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::{cfg, list, run, sha_file};
use futures::future::BoxFuture;
use idm_core::{Config, Downloader, Error, HostResolver, NetConfig, NetworkPolicy, Request};
use idm_testserver::{Behavior, TestServer};

fn policy_cfg(policy: NetworkPolicy) -> Config {
    Config {
        network: NetConfig {
            policy,
            ..NetConfig::default()
        },
        ..cfg()
    }
}

/// Allows only 127.0.0.1, standing in for "the public internet" so the mock
/// server is reachable while every other address counts as internal.
fn only_localhost() -> NetworkPolicy {
    NetworkPolicy::Custom(Arc::new(|ip| ip == IpAddr::V4(Ipv4Addr::LOCALHOST)))
}

/// A resolver with scripted answers: call `n` gets `answers[min(n, len-1)]`.
struct Scripted {
    answers: Vec<Vec<IpAddr>>,
    calls: AtomicUsize,
}

impl HostResolver for Scripted {
    fn lookup(&self, _host: &str) -> BoxFuture<'static, std::io::Result<Vec<IpAddr>>> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        let a = self.answers[n.min(self.answers.len() - 1)].clone();
        Box::pin(async move { Ok(a) })
    }
}

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

#[tokio::test]
async fn public_only_blocks_loopback_literal() {
    let srv = TestServer::start(Behavior::sized(1000)).await;
    let dir = tempfile::tempdir().unwrap();
    let dl = Downloader::new(policy_cfg(NetworkPolicy::PublicOnly)).unwrap();
    let out = run(&dl, Request::new(srv.file_url(), dir.path())).await;
    assert!(matches!(out.result, Err(Error::Blocked(_))), "{:?}", out.result);
    assert_eq!(srv.stats().requests.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn public_only_checks_resolved_address_not_hostname() {
    // "localhost" looks like a name, but resolves to loopback.
    let srv = TestServer::start(Behavior::sized(1000)).await;
    let dir = tempfile::tempdir().unwrap();
    let dl = Downloader::new(policy_cfg(NetworkPolicy::PublicOnly)).unwrap();
    let url = format!("http://localhost:{}/file", srv.addr.port());
    let out = run(&dl, Request::new(url, dir.path())).await;
    assert!(matches!(out.result, Err(Error::Blocked(_))), "{:?}", out.result);
    assert_eq!(srv.stats().requests.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn hostname_resolving_to_metadata_address_is_blocked() {
    let dir = tempfile::tempdir().unwrap();
    let r = Arc::new(Scripted {
        answers: vec![vec![ip("169.254.169.254")]],
        calls: AtomicUsize::new(0),
    });
    let dl = Downloader::with_resolver(policy_cfg(NetworkPolicy::PublicOnly), r.clone()).unwrap();
    let out = run(
        &dl,
        Request::new("http://totally-public.example/latest/meta-data", dir.path()),
    )
    .await;
    assert!(matches!(out.result, Err(Error::Blocked(_))), "{:?}", out.result);
    assert_eq!(r.calls.load(Ordering::SeqCst), 1, "a block must not be retried");
}

#[tokio::test]
async fn only_validated_addresses_are_used() {
    // The name resolves to a blocked and an allowed address; the connection
    // must go to the allowed one only.
    let srv = TestServer::start(Behavior::sized(2 << 20)).await;
    let dir = tempfile::tempdir().unwrap();
    let r = Arc::new(Scripted {
        answers: vec![vec![ip("10.0.0.1"), ip("127.0.0.1")]],
        calls: AtomicUsize::new(0),
    });
    let dl = Downloader::with_resolver(policy_cfg(only_localhost()), r).unwrap();
    let url = format!("http://files.example:{}/file", srv.addr.port());
    let out = run(&dl, Request::new(url, dir.path())).await;
    assert_eq!(sha_file(out.path()), srv.sha256());
}

#[tokio::test]
async fn dns_rebinding_is_blocked() {
    // First answer is allowed; later answers rebind to an internal address.
    // New connections (segments) resolve again and must be refused, not sent
    // to the rebound address.
    let srv = TestServer::start(Behavior {
        throttle: Some(4 << 20),
        ..Behavior::sized(4 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let r = Arc::new(Scripted {
        answers: vec![vec![ip("127.0.0.1")], vec![ip("127.0.0.2")]],
        calls: AtomicUsize::new(0),
    });
    let dl = Downloader::with_resolver(policy_cfg(only_localhost()), r.clone()).unwrap();
    let url = format!("http://rebind.example:{}/file", srv.addr.port());
    let out = run(&dl, Request::new(url, dir.path()).connections(4)).await;
    assert!(matches!(out.result, Err(Error::Blocked(_))), "{:?}", out.result);
    assert!(r.calls.load(Ordering::SeqCst) >= 2);
    // Only the probe reached the server.
    assert_eq!(srv.stats().requests.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn redirect_to_private_ip_is_blocked() {
    let srv = TestServer::start(Behavior::sized(1000)).await;
    let dir = tempfile::tempdir().unwrap();
    let dl = Downloader::new(policy_cfg(only_localhost())).unwrap();
    for target in [
        format!("http://127.0.0.2:{}/file", srv.addr.port()),
        "http://169.254.169.254/latest/meta-data".to_owned(),
        "http://[::1]/".to_owned(),
        "http://[::ffff:10.0.0.1]/".to_owned(),
    ] {
        let url = srv.url(&format!("/redirect-to?url={target}"));
        let out = run(&dl, Request::new(url, dir.path())).await;
        assert!(
            matches!(out.result, Err(Error::Blocked(_))),
            "{target}: {:?}",
            out.result
        );
    }
    assert!(list(dir.path()).is_empty());
}

#[tokio::test]
async fn redirect_to_other_scheme_is_blocked() {
    let srv = TestServer::start(Behavior::sized(1000)).await;
    let dir = tempfile::tempdir().unwrap();
    let dl = Downloader::new(cfg()).unwrap();
    for target in [
        "file:///etc/passwd",
        "ftp://example.com/x",
        "gopher://example.com/",
    ] {
        let url = srv.url(&format!("/redirect-to?url={target}"));
        let out = run(&dl, Request::new(url, dir.path())).await;
        assert!(
            matches!(out.result, Err(Error::UnsupportedScheme(_))),
            "{target}: {:?}",
            out.result
        );
    }
}

#[tokio::test]
async fn non_http_urls_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let dl = Downloader::new(cfg()).unwrap();
    let out = run(&dl, Request::new("file:///etc/passwd", dir.path())).await;
    assert!(matches!(out.result, Err(Error::UnsupportedScheme(_))));
    let out = run(&dl, Request::new("not a url", dir.path())).await;
    assert!(matches!(out.result, Err(Error::InvalidUrl(_))));
}

async fn saved_name(disposition: &str) -> (String, tempfile::TempDir) {
    // Nest the download dir so an escape would land in `outer`.
    let outer = tempfile::tempdir().unwrap();
    let dir = outer.path().join("downloads");
    let srv = TestServer::start(Behavior {
        content_disposition: Some(disposition.to_owned()),
        ..Behavior::sized(1000)
    })
    .await;
    let dl = Downloader::new(cfg()).unwrap();
    let out = run(&dl, Request::new(srv.file_url(), &dir)).await;
    let path = out.path().to_owned();
    assert_eq!(sha_file(&path), srv.sha256());
    assert_eq!(
        path.parent().unwrap().canonicalize().unwrap(),
        dir.canonicalize().unwrap()
    );
    assert_eq!(
        list(outer.path()),
        vec!["downloads"],
        "nothing may be written outside"
    );
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    (name, outer)
}

#[tokio::test]
async fn hostile_filenames_are_sanitized() {
    let cases = [
        ("attachment; filename=\"../../x\"", "x"),
        ("attachment; filename=\"..\\\\..\\\\evil.exe\"", "evil.exe"),
        ("attachment; filename*=UTF-8''..%2F..%2Fetc%2Fpasswd", "passwd"),
        ("attachment; filename=\"CON\"", "_CON"),
        ("attachment; filename=\"nul.txt\"", "_nul.txt"),
        ("attachment; filename=\"..\"", "download"),
        ("attachment; filename=\"a\tb.txt\"", "a_b.txt"),
    ];
    for (cd, expected) in cases {
        let (name, _dir) = saved_name(cd).await;
        assert_eq!(name, expected, "{cd}");
    }
}

#[tokio::test]
async fn very_long_filename_is_truncated() {
    let long = format!("attachment; filename=\"{}.bin\"", "a".repeat(2000));
    let (name, _dir) = saved_name(&long).await;
    assert!(name.len() <= 200, "{}", name.len());
    assert!(name.ends_with(".bin"));
}

#[tokio::test]
async fn user_supplied_name_is_sanitized_too() {
    let outer = tempfile::tempdir().unwrap();
    let dir = outer.path().join("d");
    let srv = TestServer::start(Behavior::sized(1000)).await;
    let dl = Downloader::new(cfg()).unwrap();
    let out = run(
        &dl,
        Request::new(srv.file_url(), &dir).file_name("../../../escape.txt"),
    )
    .await;
    assert_eq!(out.path().file_name().unwrap(), "escape.txt");
    assert_eq!(list(outer.path()), vec!["d"]);
}

fn hv(s: &str) -> idm_core::header::HeaderValue {
    idm_core::header::HeaderValue::from_str(s).unwrap()
}

#[tokio::test]
async fn caller_headers_reach_every_request() {
    use idm_core::header::{COOKIE, REFERER};
    let srv = TestServer::start(Behavior {
        require_cookie: Some("sid=abc".into()),
        ..Behavior::sized(8 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let dl = Downloader::new(cfg()).unwrap();
    let req = Request::new(srv.file_url(), dir.path())
        .connections(4)
        .header(COOKIE, hv("sid=abc"))
        .header(REFERER, hv("https://example.com/page"));
    let out = run(&dl, req).await;
    let path = out.result.expect("download with cookie");
    assert_eq!(sha_file(&path), srv.sha256());
    let s = srv.stats();
    let reqs = s.requests.load(Ordering::SeqCst);
    assert!(reqs > 1, "probe plus segment requests");
    assert_eq!(s.with_cookie.load(Ordering::SeqCst), reqs);
    assert_eq!(s.with_referer.load(Ordering::SeqCst), reqs);
}

#[tokio::test]
async fn cookies_do_not_follow_cross_origin_redirects() {
    use idm_core::header::{COOKIE, REFERER};
    // Different port means different origin.
    let target = TestServer::start(Behavior::sized(4 << 20)).await;
    let front = TestServer::start(Behavior::sized(1)).await;
    let url = front.url(&format!("/redirect-to?url={}", target.file_url()));
    let dir = tempfile::tempdir().unwrap();
    let dl = Downloader::new(cfg()).unwrap();
    let req = Request::new(url, dir.path())
        .header(COOKIE, hv("sid=secret"))
        .header(REFERER, hv("https://example.com/page"));
    let path = run(&dl, req).await.result.expect("download");
    assert_eq!(sha_file(&path), target.sha256());
    let s = target.stats();
    assert!(s.requests.load(Ordering::SeqCst) > 0);
    assert_eq!(s.with_cookie.load(Ordering::SeqCst), 0, "cookie leaked");
    // Non-credential headers still go along, as a browser would send them.
    assert_eq!(
        s.with_referer.load(Ordering::SeqCst),
        s.requests.load(Ordering::SeqCst)
    );
}

#[tokio::test]
async fn engine_controlled_headers_are_rejected() {
    use idm_core::header::RANGE;
    let srv = TestServer::start(Behavior::sized(1000)).await;
    let dir = tempfile::tempdir().unwrap();
    let dl = Downloader::new(cfg()).unwrap();
    let req = Request::new(srv.file_url(), dir.path()).header(RANGE, hv("bytes=5-"));
    let out = run(&dl, req).await;
    assert!(
        matches!(out.result, Err(Error::InvalidHeader(ref h)) if h == "range"),
        "{:?}",
        out.result
    );
    assert_eq!(srv.stats().requests.load(Ordering::SeqCst), 0);
}
