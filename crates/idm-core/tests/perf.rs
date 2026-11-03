//! Milestone checks that move a lot of data. Ignored by default; run with
//! `cargo test --release -p idm-core --test perf -- --ignored --nocapture`.

mod common;

use std::time::{Duration, Instant};

use common::{cfg, run, sha_file};
use idm_core::{Config, Downloader, Request};
use idm_testserver::{Behavior, TestServer};

const GIB: u64 = 1 << 30;

async fn timed(size: u64, throttle: Option<u64>, connections: usize) -> Duration {
    let srv = TestServer::start(Behavior {
        throttle,
        ..Behavior::sized(size)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let c = Config {
        work_stealing: false,
        ..cfg()
    };
    let dl = Downloader::new(c).unwrap();
    let start = Instant::now();
    let out = run(
        &dl,
        Request::new(srv.file_url(), dir.path()).connections(connections),
    )
    .await;
    let t = start.elapsed();
    assert_eq!(sha_file(out.path()), srv.sha256());
    t
}

/// M1: 1 GiB over one connection matches its SHA-256.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn m1_one_gib_single_connection() {
    let t = timed(GIB, None, 1).await;
    eprintln!(
        "1 GiB, 1 connection: {t:?} ({:.0} MiB/s)",
        1024.0 / t.as_secs_f64()
    );
}

/// M2: 1 GiB over eight connections matches its SHA-256.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn m2_one_gib_eight_connections() {
    let t = timed(GIB, None, 8).await;
    eprintln!(
        "1 GiB, 8 connections: {t:?} ({:.0} MiB/s)",
        1024.0 / t.as_secs_f64()
    );
}

/// M2: with every connection throttled to 5 MiB/s, eight connections are
/// close to eight times faster than one.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn m2_scales_on_throttled_server() {
    let size = 80 << 20;
    let one = timed(size, Some(5 << 20), 1).await;
    let eight = timed(size, Some(5 << 20), 8).await;
    let speedup = one.as_secs_f64() / eight.as_secs_f64();
    eprintln!("80 MiB at 5 MiB/s per connection: 1 conn {one:?}, 8 conn {eight:?}, speedup {speedup:.2}x");
    assert!(speedup >= 6.5, "speedup {speedup:.2}x");
}
