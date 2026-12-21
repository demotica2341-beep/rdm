//! The `rdm` binary: exit codes, output, and safe defaults.

use std::process::{Command, Output};
use std::sync::atomic::Ordering;

use rdm_testserver::{Behavior, TestServer};
use sha2::{Digest, Sha256};

/// A download list of the tests' own, so they never touch the user's.
fn home() -> &'static std::path::Path {
    static HOME: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    HOME.get_or_init(|| tempfile::tempdir().unwrap()).path()
}

fn rdm(args: &[&str]) -> Output {
    rdm_in(home(), args)
}

fn rdm_in(home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rdm"))
        .env("RDM_HOME", home)
        .env("RDM_NO_NOTIFY", "1")
        .args(args)
        .output()
        .expect("run rdm")
}

fn saved_list(home: &std::path::Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(home.join("downloads.json")).unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn downloads_are_recorded_and_expired_links_explained() {
    let srv = TestServer::start(Behavior {
        token: Some("new".into()),
        ..Behavior::sized(1 << 20)
    })
    .await;
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().to_str().unwrap();

    let old = format!("{}?token=old", srv.file_url());
    let out = rdm_in(
        home.path(),
        &[&old, "-o", d, "--allow-private", "-q", "-n", "file"],
    );
    assert_eq!(out.status.code(), Some(1));
    let err = text(&out.stderr);
    assert!(err.contains("expired") && err.contains("new link"), "{err}");
    let list = saved_list(home.path());
    assert_eq!(list["downloads"][0]["status"], "linkExpired");

    // The same download with a fresh link: one entry, now finished.
    let new = format!("{}?token=new", srv.file_url());
    let out = rdm_in(
        home.path(),
        &[&new, "-o", d, "--allow-private", "-q", "-n", "file"],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let list = saved_list(home.path());
    let downloads = list["downloads"].as_array().unwrap();
    assert_eq!(downloads.len(), 1, "{list:#}");
    assert_eq!(downloads[0]["status"], "done");
    assert_eq!(downloads[0]["fileName"], "file");
    assert_eq!(downloads[0]["url"], new.as_str());
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn files(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn success_prints_path_and_exits_zero() {
    let srv = TestServer::start(Behavior::sized(3 << 20)).await;
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().to_str().unwrap();
    let sha = srv.sha256();
    let out = rdm(&[
        &srv.file_url(),
        "-o",
        d,
        "--allow-private",
        "--sha256",
        &sha,
        "-q",
    ]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let printed = text(&out.stdout);
    let path = std::path::Path::new(printed.trim());
    assert_eq!(path.file_name().unwrap(), "file");
    assert_eq!(hex::encode(Sha256::digest(std::fs::read(path).unwrap())), sha);
    assert!(out.stderr.is_empty(), "quiet mode wrote: {}", text(&out.stderr));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn private_addresses_are_refused_by_default() {
    let srv = TestServer::start(Behavior::sized(1000)).await;
    let dir = tempfile::tempdir().unwrap();
    let out = rdm(&[&srv.file_url(), "-o", dir.path().to_str().unwrap(), "-q"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("blocked by network policy"),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(srv.stats().requests.load(Ordering::SeqCst), 0);
    assert!(files(dir.path()).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checksum_mismatch_fails_and_keeps_nothing() {
    let srv = TestServer::start(Behavior::sized(1 << 20)).await;
    let dir = tempfile::tempdir().unwrap();
    let bad = "ab".repeat(32);
    let out = rdm(&[
        &srv.file_url(),
        "-o",
        dir.path().to_str().unwrap(),
        "--allow-private",
        "-q",
        "--sha256",
        &bad,
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("checksum mismatch"),
        "{}",
        text(&out.stderr)
    );
    assert!(files(dir.path()).is_empty(), "{:?}", files(dir.path()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn name_option_is_sanitized() {
    let srv = TestServer::start(Behavior::sized(1000)).await;
    let outer = tempfile::tempdir().unwrap();
    let dir = outer.path().join("dl");
    let out = rdm(&[
        &srv.file_url(),
        "-o",
        dir.to_str().unwrap(),
        "--allow-private",
        "-q",
        "-n",
        "../../evil.txt",
    ]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(files(&dir), vec!["evil.txt"]);
    assert_eq!(files(outer.path()), vec!["dl"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn not_found_reports_clearly() {
    let srv = TestServer::start(Behavior::sized(1000)).await;
    let dir = tempfile::tempdir().unwrap();
    let out = rdm(&[
        &srv.url("/missing"),
        "-o",
        dir.path().to_str().unwrap(),
        "--allow-private",
        "-q",
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("not on the server (HTTP 404)"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn bad_arguments_are_usage_errors() {
    for args in [
        vec!["http://x/", "--limit", "fast"],
        vec!["http://x/", "--limit", "0"],
        vec!["http://x/", "-c", "lots"],
        vec![],
    ] {
        let out = rdm(&args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", text(&out.stderr));
    }
    let out = rdm(&["http://x/", "-c", "0"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("at least 1"));
}

#[test]
fn non_http_urls_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let out = rdm(&["file:///etc/passwd", "-o", dir.path().to_str().unwrap(), "-q"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("unsupported URL scheme"),
        "{}",
        text(&out.stderr)
    );
}
