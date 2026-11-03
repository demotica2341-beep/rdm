//! The `idm` binary: exit codes, output, and safe defaults.

use std::process::{Command, Output};
use std::sync::atomic::Ordering;

use idm_testserver::{Behavior, TestServer};
use sha2::{Digest, Sha256};

fn idm(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_idm"))
        .args(args)
        .output()
        .expect("run idm")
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
    let out = idm(&[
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
    let out = idm(&[&srv.file_url(), "-o", dir.path().to_str().unwrap(), "-q"]);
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
    let out = idm(&[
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
    let out = idm(&[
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
    let out = idm(&[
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
        let out = idm(&args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", text(&out.stderr));
    }
    let out = idm(&["http://x/", "-c", "0"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("at least 1"));
}

#[test]
fn non_http_urls_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let out = idm(&["file:///etc/passwd", "-o", dir.path().to_str().unwrap(), "-q"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("unsupported URL scheme"),
        "{}",
        text(&out.stderr)
    );
}
