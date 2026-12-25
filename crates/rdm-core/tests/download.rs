//! End-to-end downloads against the mock server. Every successful case ends
//! with a SHA-256 comparison against the generated content.

mod common;

use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use common::{cfg, list, run, run_with, sha_file};
use rdm_core::{Config, Downloader, Error, Event, Request};
use rdm_testserver::{Behavior, RangeMode, TestServer};

fn dl(cfg: Config) -> Downloader {
    Downloader::new(cfg).unwrap()
}

#[tokio::test]
async fn single_connection() {
    let srv = TestServer::start(Behavior::sized(3 << 20)).await;
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dl(cfg()),
        Request::new(srv.file_url(), dir.path()).connections(1),
    )
    .await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert_eq!(list(dir.path()), vec!["file"]);
    assert!(out.count(|e| matches!(e, Event::Started { segments: 1, .. })) == 1);
    assert!(matches!(out.events.last(), Some(Event::Finished { .. })));
}

#[tokio::test]
async fn segmented_eight_connections() {
    let srv = TestServer::start(Behavior::sized(32 << 20)).await;
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dl(cfg()),
        Request::new(srv.file_url(), dir.path()).connections(8),
    )
    .await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert!(out.count(|e| matches!(e, Event::Started { segments: 8, .. })) == 1);
    assert!(srv.stats().partial_responses.load(Ordering::SeqCst) >= 9); // probe + 8
    // Work stealing may split segments under load, so check coverage rather
    // than an exact count: finished segments tile the file exactly.
    let mut done: Vec<(u64, u64)> = out
        .events
        .iter()
        .filter_map(|e| match e {
            Event::SegmentDone { start, end } => Some((*start, *end)),
            _ => None,
        })
        .collect();
    done.sort();
    assert!(done.len() >= 8);
    assert_eq!(done.first().map(|d| d.0), Some(0));
    assert!(done.windows(2).all(|w| w[0].1 == w[1].0), "{done:?}");
    assert_eq!(done.last().map(|d| d.1), Some(32 << 20));
}

#[tokio::test]
async fn progress_is_rate_limited_not_per_chunk() {
    let srv = TestServer::start(Behavior {
        throttle: Some(1 << 20),
        ..Behavior::sized(4 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dl(cfg()),
        Request::new(srv.file_url(), dir.path()).connections(4),
    )
    .await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    // ~1 s at a 50 ms interval: far fewer events than the 256 chunks sent.
    let n = out.count(|e| matches!(e, Event::Progress(_)));
    assert!((5..=60).contains(&n), "{n} progress events");
}

#[tokio::test]
async fn small_file_stays_on_one_connection() {
    let srv = TestServer::start(Behavior::sized(300_000)).await;
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dl(cfg()),
        Request::new(srv.file_url(), dir.path()).connections(8),
    )
    .await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert!(out.count(|e| matches!(e, Event::Started { segments: 1, .. })) == 1);
}

#[tokio::test]
async fn empty_file() {
    let srv = TestServer::start(Behavior::sized(0)).await;
    let dir = tempfile::tempdir().unwrap();
    let out = run(&dl(cfg()), Request::new(srv.file_url(), dir.path())).await;
    assert_eq!(std::fs::metadata(out.path()).unwrap().len(), 0);
}

#[tokio::test]
async fn no_range_support_uses_single_stream() {
    let srv = TestServer::start(Behavior {
        ranges: RangeMode::None,
        ..Behavior::sized(5 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dl(cfg()),
        Request::new(srv.file_url(), dir.path()).connections(8),
    )
    .await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert!(out.count(|e| matches!(e, Event::Started { ranges: false, .. })) == 1);
}

#[tokio::test]
async fn accept_ranges_header_alone_is_not_trusted() {
    let srv = TestServer::start(Behavior {
        ranges: RangeMode::ClaimsButIgnores,
        ..Behavior::sized(5 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dl(cfg()),
        Request::new(srv.file_url(), dir.path()).connections(8),
    )
    .await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert!(out.count(|e| matches!(e, Event::Started { ranges: false, .. })) == 1);
    assert_eq!(srv.stats().partial_responses.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn lying_server_falls_back_to_single_stream() {
    let srv = TestServer::start(Behavior {
        ranges: RangeMode::Lying,
        ..Behavior::sized(6 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dl(cfg()),
        Request::new(srv.file_url(), dir.path()).connections(4),
    )
    .await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert_eq!(out.count(|e| matches!(e, Event::FallbackSingleStream { .. })), 1);
    assert_eq!(list(dir.path()), vec!["file"]);
}

#[tokio::test]
async fn chunked_unknown_size() {
    let srv = TestServer::start(Behavior {
        ranges: RangeMode::None,
        chunked: true,
        ..Behavior::sized(3 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let out = run(&dl(cfg()), Request::new(srv.file_url(), dir.path())).await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert!(out.count(|e| matches!(e, Event::Started { total: None, .. })) == 1);
}

#[tokio::test]
async fn dropped_connections_are_retried() {
    let srv = TestServer::start(Behavior {
        drop_first: 6,
        ..Behavior::sized(16 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dl(cfg()),
        Request::new(srv.file_url(), dir.path()).connections(4),
    )
    .await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert!(out.count(|e| matches!(e, Event::Retrying { .. })) >= 4);
}

#[tokio::test]
async fn dropped_connection_in_single_stream_restarts() {
    let srv = TestServer::start(Behavior {
        ranges: RangeMode::None,
        drop_first: 2,
        ..Behavior::sized(4 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let out = run(&dl(cfg()), Request::new(srv.file_url(), dir.path())).await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert_eq!(out.count(|e| matches!(e, Event::Retrying { .. })), 2);
}

#[tokio::test]
async fn stalled_streams_are_dropped_and_retried() {
    let srv = TestServer::start(Behavior {
        stall_first: 2,
        stall_after: 100_000,
        ..Behavior::sized(8 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let start = Instant::now();
    let out = run(
        &dl(cfg()),
        Request::new(srv.file_url(), dir.path()).connections(4),
    )
    .await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    let stalls = out.count(|e| matches!(e, Event::Retrying { reason, .. } if reason.contains("stalled")));
    assert!(stalls >= 1, "{:#?}", out.events);
    assert!(start.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn too_many_requests_honors_retry_after() {
    let srv = TestServer::start(Behavior {
        too_many: 0..3,
        retry_after_secs: 1,
        ..Behavior::sized(4 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let start = Instant::now();
    let out = run(
        &dl(cfg()),
        Request::new(srv.file_url(), dir.path()).connections(4),
    )
    .await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    // The probe saw three 429s, each with Retry-After: 1.
    assert!(start.elapsed() >= Duration::from_secs(3), "{:?}", start.elapsed());
    assert_eq!(out.count(|e| matches!(e, Event::Retrying { .. })), 3);
}

#[tokio::test]
async fn intermittent_503() {
    let srv = TestServer::start(Behavior {
        unavailable_every: Some(3),
        ..Behavior::sized(16 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dl(cfg()),
        Request::new(srv.file_url(), dir.path()).connections(6),
    )
    .await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert!(out.count(|e| matches!(e, Event::Retrying { .. })) >= 1);
}

#[tokio::test]
async fn not_found_fails_immediately() {
    let srv = TestServer::start(Behavior::sized(1000)).await;
    let dir = tempfile::tempdir().unwrap();
    let out = run(&dl(cfg()), Request::new(srv.url("/nope"), dir.path())).await;
    assert!(
        matches!(out.result, Err(Error::NotFound(404))),
        "{:?}",
        out.result
    );
    assert_eq!(out.count(|e| matches!(e, Event::Retrying { .. })), 0);
    assert!(matches!(out.events.last(), Some(Event::Failed { .. })));
}

#[tokio::test]
async fn retries_give_up_eventually() {
    let srv = TestServer::start(Behavior {
        unavailable_every: Some(1),
        ..Behavior::sized(1000)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let out = run(&dl(cfg()), Request::new(srv.file_url(), dir.path())).await;
    assert!(
        matches!(out.result, Err(Error::HttpStatus { status: 503, .. })),
        "{:?}",
        out.result
    );
    assert_eq!(srv.stats().requests.load(Ordering::SeqCst), 8);
}

#[tokio::test]
async fn a_network_outage_is_ridden_out() {
    let srv = Arc::new(
        TestServer::start(Behavior {
            throttle: Some(2 << 20),
            ..Behavior::sized(8 << 20)
        })
        .await,
    );
    let dir = tempfile::tempdir().unwrap();
    let s2 = srv.clone();
    let mut cut = false;
    let out = run_with(
        &dl(cfg()),
        Request::new(srv.file_url(), dir.path()).connections(4),
        move |ev, _| {
            if let Event::Progress(p) = ev
                && !cut
                && p.downloaded > (1 << 20)
            {
                cut = true;
                // The network goes away for 2 s: far more failed attempts
                // than the 8 that used to end a download.
                s2.update(|b| b.offline = true);
                let s3 = s2.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    s3.update(|b| {
                        b.offline = false;
                        b.throttle = None;
                    });
                });
            }
        },
    )
    .await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    let retries = out.count(|e| matches!(e, Event::Retrying { .. }));
    assert!(
        retries > 8,
        "only {retries} retries: the outage was too short to prove anything"
    );
    // Progress made before the outage was kept, not downloaded again.
    assert_eq!(out.count(|e| matches!(e, Event::Restarted { .. })), 0);
}

#[tokio::test]
async fn an_outage_that_never_ends_fails_after_the_allowed_time() {
    let srv = Arc::new(
        TestServer::start(Behavior {
            throttle: Some(2 << 20),
            ..Behavior::sized(8 << 20)
        })
        .await,
    );
    let dir = tempfile::tempdir().unwrap();
    let c = Config {
        backoff: rdm_core::Backoff {
            network_retry_for: Duration::from_millis(1200),
            ..cfg().backoff
        },
        ..cfg()
    };
    let s2 = srv.clone();
    let mut cut_at = None;
    let out = run_with(
        &dl(c),
        Request::new(srv.file_url(), dir.path()).connections(4),
        |ev, _| {
            if let Event::Progress(p) = ev
                && cut_at.is_none()
                && p.downloaded > (1 << 20)
            {
                cut_at = Some(Instant::now());
                s2.update(|b| b.offline = true);
            }
        },
    )
    .await;
    assert!(
        matches!(
            out.result,
            Err(Error::Network(_) | Error::BodyEndedEarly { .. } | Error::Stalled(_))
        ),
        "{:?}",
        out.result
    );
    let waited = cut_at.unwrap().elapsed();
    assert!(
        waited >= Duration::from_millis(1200),
        "gave up after only {waited:?}"
    );
    assert!(waited < Duration::from_secs(10), "kept trying for {waited:?}");
    // The partial file is kept for a later resume.
    assert_eq!(list(dir.path()), vec!["file.part", "file.part.rdm"]);
}

async fn pause_midway(dl: &Downloader, srv: &TestServer, dir: &std::path::Path, at: u64) -> u64 {
    let out = run_with(dl, Request::new(srv.file_url(), dir).connections(4), |ev, c| {
        if let Event::Progress(p) = ev
            && p.downloaded >= at
        {
            c.pause();
        }
    })
    .await;
    assert!(matches!(out.result, Err(Error::Paused)), "{:?}", out.result);
    let Some(Event::Paused { downloaded }) = out.events.last() else {
        panic!("{:?}", out.events.last())
    };
    *downloaded
}

#[tokio::test]
async fn pause_and_resume() {
    let srv = TestServer::start(Behavior {
        throttle: Some(2 << 20),
        ..Behavior::sized(8 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let d = dl(cfg());
    let saved = pause_midway(&d, &srv, dir.path(), 2 << 20).await;
    assert!(saved > 0);
    assert_eq!(list(dir.path()), vec!["file.part", "file.part.rdm"]);

    let before = srv.stats().requests.load(Ordering::SeqCst);
    let out = run(&d, Request::new(srv.file_url(), dir.path()).connections(4)).await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    let resumed = out.events.iter().find_map(|e| match e {
        Event::Started { resumed_from, .. } => Some(*resumed_from),
        _ => None,
    });
    assert_eq!(resumed, Some(saved));
    assert_eq!(out.count(|e| matches!(e, Event::Restarted { .. })), 0);
    assert_eq!(list(dir.path()), vec!["file"]);
    assert!(srv.stats().requests.load(Ordering::SeqCst) > before);
}

#[tokio::test]
async fn changed_etag_on_resume_restarts_from_zero() {
    let srv = TestServer::start(Behavior {
        throttle: Some(2 << 20),
        ..Behavior::sized(8 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let d = dl(cfg());
    pause_midway(&d, &srv, dir.path(), 2 << 20).await;
    let old_sha = srv.sha256();
    srv.update(|b| {
        b.version += 1;
        b.throttle = None;
    });
    let out = run(&d, Request::new(srv.file_url(), dir.path())).await;
    assert_ne!(old_sha, srv.sha256());
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert_eq!(out.count(|e| matches!(e, Event::Restarted { .. })), 1);
    assert_eq!(list(dir.path()), vec!["file"]);
}

/// Pauses a download of `url` once `at` bytes are in.
async fn pause_url_midway(dl: &Downloader, url: String, dir: &std::path::Path, at: u64) -> u64 {
    let out = run_with(dl, Request::new(url, dir).connections(4), |ev, c| {
        if let Event::Progress(p) = ev
            && p.downloaded >= at
        {
            c.pause();
        }
    })
    .await;
    assert!(matches!(out.result, Err(Error::Paused)), "{:?}", out.result);
    match out.events.last() {
        Some(Event::Paused { downloaded }) => *downloaded,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn new_link_continues_a_paused_download() {
    let srv = TestServer::start(Behavior {
        token: Some("a".into()),
        throttle: Some(2 << 20),
        ..Behavior::sized(8 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let d = dl(cfg());
    let old = format!("{}?token=a", srv.file_url());
    let saved = pause_url_midway(&d, old.clone(), dir.path(), 2 << 20).await;

    // Hours later the link has expired: the old one is refused, and the
    // partial download is left alone.
    srv.update(|b| {
        b.token = Some("b".into());
        b.throttle = None;
    });
    let expired = run(&d, Request::new(old, dir.path())).await;
    assert!(
        matches!(expired.result, Err(Error::LinkExpired(403))),
        "{:?}",
        expired.result
    );
    assert_eq!(list(dir.path()), vec!["file.part", "file.part.rdm"]);

    // A fresh link from the website continues where it stopped.
    let out = run(
        &d,
        Request::new(format!("{}?token=b", srv.file_url()), dir.path()),
    )
    .await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    let resumed = out.events.iter().find_map(|e| match e {
        Event::Started { resumed_from, .. } => Some(*resumed_from),
        _ => None,
    });
    assert_eq!(resumed, Some(saved));
    assert_eq!(out.count(|e| matches!(e, Event::Restarted { .. })), 0);
    assert_eq!(list(dir.path()), vec!["file"]);
}

#[tokio::test]
async fn new_link_to_a_different_file_does_not_reuse_progress() {
    let srv = TestServer::start(Behavior {
        throttle: Some(2 << 20),
        ..Behavior::sized(8 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let d = dl(cfg());
    pause_url_midway(&d, format!("{}?v=1", srv.file_url()), dir.path(), 2 << 20).await;
    // Same name and size, but a different version of the file.
    srv.update(|b| {
        b.version += 1;
        b.throttle = None;
    });
    let out = run(&d, Request::new(format!("{}?v=2", srv.file_url()), dir.path())).await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    // The other download's progress is kept, untouched, for its own link.
    assert_eq!(list(dir.path()), vec!["file (1)", "file.part", "file.part.rdm"]);
}

/// One slow connection, so fast workers finish early and steal work, making
/// new requests after the change.
fn uneven(size: u64) -> Behavior {
    Behavior {
        uneven: vec![4 << 20, 4 << 20, 4 << 20, 256 << 10],
        ..Behavior::sized(size)
    }
}

#[tokio::test]
async fn file_changing_mid_download_restarts() {
    let srv = Arc::new(TestServer::start(uneven(8 << 20)).await);
    let dir = tempfile::tempdir().unwrap();
    let s2 = srv.clone();
    let mut changed = false;
    let c = Config {
        min_segment_size: 256 << 10,
        ..cfg()
    };
    let out = run_with(
        &dl(c),
        Request::new(srv.file_url(), dir.path()).connections(4),
        move |ev, _| {
            if let Event::Progress(p) = ev
                && !changed
                && p.downloaded > (1 << 20)
            {
                changed = true;
                s2.update(|b| {
                    b.version += 1;
                    b.uneven.clear();
                });
            }
        },
    )
    .await;
    // The first request after the change sends If-Range with the old ETag,
    // gets a full 200, and the job starts over: never a mix of versions.
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert!(out.count(|e| matches!(e, Event::Restarted { .. })) >= 1);
    assert_eq!(list(dir.path()), vec!["file"]);
}

/// The file changes, and the server still serves the ranges asked for: it
/// ignores `If-Range`, or has only a weak ETag, which can't be sent there.
#[tokio::test]
async fn a_changed_file_is_noticed_from_the_ranges_alone() {
    let ignores = |b: &mut Behavior| b.ignore_if_range = true;
    let weak = |b: &mut Behavior| (b.weak_etag, b.last_modified) = (true, false);
    let dated = |b: &mut Behavior| (b.etag, b.ignore_if_range) = (false, true);
    for set in [ignores as fn(&mut Behavior), weak, dated] {
        let mut b = uneven(8 << 20);
        set(&mut b);
        let srv = Arc::new(TestServer::start(b).await);
        let dir = tempfile::tempdir().unwrap();
        let s2 = srv.clone();
        let mut changed = false;
        let c = Config {
            min_segment_size: 256 << 10,
            ..cfg()
        };
        let out = run_with(
            &dl(c),
            Request::new(srv.file_url(), dir.path()).connections(4),
            move |ev, _| {
                if let Event::Progress(p) = ev
                    && !changed
                    && p.downloaded > (1 << 20)
                {
                    changed = true;
                    s2.update(|b| {
                        b.version += 1;
                        b.uneven.clear();
                    });
                }
            },
        )
        .await;
        assert_eq!(sha_file(out.path()), srv.sha256());
        assert!(out.count(|e| matches!(e, Event::Restarted { .. })) >= 1);
    }
}

/// Progress that can't be read right now must not be thrown away.
#[cfg(windows)]
#[tokio::test]
async fn saved_progress_in_use_by_another_program_is_kept() {
    use std::os::windows::fs::OpenOptionsExt;
    let srv = TestServer::start(Behavior {
        throttle: Some(2 << 20),
        ..Behavior::sized(8 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let d = dl(cfg());
    pause_midway(&d, &srv, dir.path(), 2 << 20).await;
    srv.update(|b| b.throttle = None);
    let hold = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(dir.path().join("file.part.rdm"))
        .unwrap();
    let out = run(&d, Request::new(srv.file_url(), dir.path())).await;
    assert!(matches!(out.result, Err(Error::Io(_))), "{:?}", out.result);
    drop(hold);
    let out = run(&d, Request::new(srv.file_url(), dir.path())).await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert_eq!(out.count(|e| matches!(e, Event::Restarted { .. })), 0);
}

#[tokio::test]
async fn cancel_removes_partial_files() {
    let srv = TestServer::start(Behavior {
        throttle: Some(1 << 20),
        ..Behavior::sized(8 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let out = run_with(&dl(cfg()), Request::new(srv.file_url(), dir.path()), |ev, c| {
        if let Event::Progress(p) = ev
            && p.downloaded > 500_000
        {
            c.cancel();
        }
    })
    .await;
    assert!(matches!(out.result, Err(Error::Cancelled)));
    assert!(matches!(out.events.last(), Some(Event::Cancelled)));
    assert!(list(dir.path()).is_empty(), "{:?}", list(dir.path()));
}

#[tokio::test]
async fn corrupt_state_file_starts_fresh() {
    let srv = TestServer::start(Behavior::sized(2 << 20)).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("file.part"), vec![7u8; 2 << 20]).unwrap();
    std::fs::write(dir.path().join("file.part.rdm"), b"{ not json").unwrap();
    let out = run(&dl(cfg()), Request::new(srv.file_url(), dir.path())).await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert_eq!(out.count(|e| matches!(e, Event::Restarted { .. })), 1);
    assert_eq!(list(dir.path()), vec!["file"]);
}

#[tokio::test]
async fn no_validators_means_no_resume() {
    let srv = TestServer::start(Behavior {
        etag: false,
        last_modified: false,
        throttle: Some(2 << 20),
        ..Behavior::sized(8 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let d = dl(cfg());
    pause_midway(&d, &srv, dir.path(), 2 << 20).await;
    srv.update(|b| b.throttle = None);
    let out = run(&d, Request::new(srv.file_url(), dir.path())).await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert_eq!(out.count(|e| matches!(e, Event::Restarted { .. })), 1);
}

#[tokio::test]
async fn checksum_verification() {
    let srv = TestServer::start(Behavior::sized(2 << 20)).await;
    let dir = tempfile::tempdir().unwrap();
    let d = dl(cfg());
    let ok = run(&d, Request::new(srv.file_url(), dir.path()).sha256(srv.sha256())).await;
    ok.path();

    let dir2 = tempfile::tempdir().unwrap();
    let bad = run(
        &d,
        Request::new(srv.file_url(), dir2.path()).sha256("00".repeat(32)),
    )
    .await;
    assert!(
        matches!(bad.result, Err(Error::ChecksumMismatch { .. })),
        "{:?}",
        bad.result
    );
    assert!(list(dir2.path()).is_empty(), "{:?}", list(dir2.path()));

    let invalid = run(&d, Request::new(srv.file_url(), dir2.path()).sha256("xyz")).await;
    assert!(matches!(invalid.result, Err(Error::InvalidChecksum(_))));
}

#[tokio::test]
async fn expired_link_is_refreshed() {
    let srv = Arc::new(
        TestServer::start(Behavior {
            token: Some("a".into()),
            ..uneven(8 << 20)
        })
        .await,
    );
    let dir = tempfile::tempdir().unwrap();
    let base = srv.file_url();
    let hook_url = format!("{base}?token=b");
    let hook: rdm_core::RefreshHook = Arc::new(move || {
        let u = hook_url.clone();
        Box::pin(async move { Some(u) })
    });
    let s2 = srv.clone();
    let mut rotated = false;
    let c = Config {
        min_segment_size: 256 << 10,
        ..cfg()
    };
    let req = Request::new(format!("{base}?token=a"), dir.path())
        .connections(4)
        .refresh_url(hook);
    let out = run_with(&dl(c), req, move |ev, _| {
        if let Event::Progress(p) = ev
            && !rotated
            && p.downloaded > (1 << 20)
        {
            rotated = true;
            // Streams already open keep going; new requests need token b.
            s2.update(|b| b.token = Some("b".into()));
        }
    })
    .await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert_eq!(out.count(|e| matches!(e, Event::UrlRefreshed)), 1);
}

#[tokio::test]
async fn expired_link_without_hook_fails_clearly() {
    let srv = TestServer::start(Behavior {
        token: Some("a".into()),
        ..Behavior::sized(1000)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dl(cfg()),
        Request::new(format!("{}?token=old", srv.file_url()), dir.path()),
    )
    .await;
    assert!(
        matches!(out.result, Err(Error::LinkExpired(403))),
        "{:?}",
        out.result
    );
}

#[tokio::test]
async fn redirect_chain_is_followed() {
    let srv = TestServer::start(Behavior::sized(1 << 20)).await;
    let dir = tempfile::tempdir().unwrap();
    let out = run(&dl(cfg()), Request::new(srv.url("/redirect/5"), dir.path())).await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    // The name comes from the final URL.
    assert_eq!(list(dir.path()), vec!["file"]);
}

#[tokio::test]
async fn redirect_cap() {
    let srv = TestServer::start(Behavior::sized(1000)).await;
    let dir = tempfile::tempdir().unwrap();
    // /redirect/N takes N + 1 hops to reach /file.
    let out = run(&dl(cfg()), Request::new(srv.url("/redirect/9"), dir.path())).await;
    assert!(out.result.is_ok(), "10 redirects are allowed: {:?}", out.result);
    let out = run(&dl(cfg()), Request::new(srv.url("/redirect/10"), dir.path())).await;
    assert!(
        matches!(out.result, Err(Error::TooManyRedirects(10))),
        "{:?}",
        out.result
    );
}

#[tokio::test]
async fn existing_file_is_not_overwritten() {
    let srv = TestServer::start(Behavior::sized(1000)).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("file"), b"mine").unwrap();
    let out = run(&dl(cfg()), Request::new(srv.file_url(), dir.path())).await;
    assert_eq!(out.path().file_name().unwrap(), "file (1)");
    assert_eq!(std::fs::read(dir.path().join("file")).unwrap(), b"mine");
}

#[tokio::test]
async fn max_file_size_is_enforced() {
    let srv = TestServer::start(Behavior::sized(5 << 20)).await;
    let dir = tempfile::tempdir().unwrap();
    let c = Config {
        max_file_size: Some(1 << 20),
        ..cfg()
    };
    let out = run(&dl(c.clone()), Request::new(srv.file_url(), dir.path())).await;
    assert!(
        matches!(out.result, Err(Error::FileTooLarge { .. })),
        "{:?}",
        out.result
    );

    // Unknown size: enforced while streaming.
    srv.update(|b| {
        b.ranges = RangeMode::None;
        b.chunked = true;
    });
    let out = run(&dl(c), Request::new(srv.file_url(), dir.path())).await;
    assert!(
        matches!(out.result, Err(Error::FileTooLarge { .. })),
        "{:?}",
        out.result
    );
    assert!(list(dir.path()).is_empty());
}

#[tokio::test]
async fn per_host_connection_limit() {
    let srv = TestServer::start(Behavior {
        throttle: Some(4 << 20),
        ..Behavior::sized(16 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let c = Config {
        per_host_connections: 3,
        ..cfg()
    };
    let out = run(&dl(c), Request::new(srv.file_url(), dir.path()).connections(8)).await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert!(srv.stats().max_active.load(Ordering::SeqCst) <= 3);
}

#[tokio::test]
async fn sequential_mode_fetches_front_to_back() {
    let srv = TestServer::start(Behavior::sized(12 << 20)).await;
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dl(cfg()),
        Request::new(srv.file_url(), dir.path())
            .connections(3)
            .sequential(true),
    )
    .await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    let done: Vec<u64> = out
        .events
        .iter()
        .filter_map(|e| match e {
            Event::SegmentDone { start, .. } => Some(*start),
            _ => None,
        })
        .collect();
    assert_eq!(done.len(), 12);
    // With 3 workers on 1 MiB chunks, no chunk finishes far ahead of the front.
    for (i, start) in done.iter().enumerate() {
        assert!(*start <= (i as u64 + 3) << 20, "chunk at {start} finished {i}th");
    }
}

#[tokio::test]
async fn rate_limit_is_respected() {
    let srv = TestServer::start(Behavior::sized(2 << 20)).await;
    let dir = tempfile::tempdir().unwrap();
    let start = Instant::now();
    let rate = NonZeroU32::new(1 << 20).unwrap();
    let out = run(
        &dl(cfg()),
        Request::new(srv.file_url(), dir.path()).rate_limit(rate),
    )
    .await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    // 2 MiB at 1 MiB/s, with no burst at the start: about 2 s.
    let t = start.elapsed();
    assert!(t >= Duration::from_millis(1800), "{t:?}");
}

#[tokio::test]
async fn rate_limit_holds_from_the_first_second() {
    let srv = TestServer::start(Behavior::sized(8 << 20)).await;
    let dir = tempfile::tempdir().unwrap();
    let rate = NonZeroU32::new(1 << 20).unwrap();
    let start = Instant::now();
    let mut at_1s = None;
    let out = run_with(
        &dl(cfg()),
        Request::new(srv.file_url(), dir.path()).rate_limit(rate),
        |ev, c| {
            if let Event::Progress(p) = ev
                && start.elapsed() >= Duration::from_secs(1)
                && at_1s.is_none()
            {
                at_1s = Some(p.downloaded);
                c.pause();
            }
        },
    )
    .await;
    assert!(matches!(out.result, Err(Error::Paused)), "{:?}", out.result);
    // One second at 1 MiB/s, plus a little for the tick that saw it.
    let got = at_1s.unwrap();
    assert!(
        got <= (1 << 20) + (1 << 20) / 2,
        "{got} bytes in the first second"
    );
}

#[tokio::test]
async fn the_speed_limit_can_be_changed_while_downloading() {
    // Lifting a limit: 8 MiB at 256 KiB/s would take half a minute.
    let srv = TestServer::start(Behavior::sized(8 << 20)).await;
    let dir = tempfile::tempdir().unwrap();
    let start = Instant::now();
    let mut lifted = false;
    let out = run_with(
        &dl(cfg()),
        Request::new(srv.file_url(), dir.path()).rate_limit(NonZeroU32::new(256 << 10).unwrap()),
        |ev, c| {
            if let Event::Progress(p) = ev
                && p.downloaded > 0
                && !lifted
            {
                lifted = true;
                c.set_rate_limit(None);
            }
        },
    )
    .await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
    // The same job carried on: it was not paused and started again.
    assert_eq!(out.count(|e| matches!(e, Event::Started { .. })), 1);

    // Imposing a limit on an unlimited download.
    let srv = TestServer::start(Behavior::sized(64 << 20)).await;
    let dir = tempfile::tempdir().unwrap();
    // The limit is set on the first progress report. The download keeps
    // going at full speed while that report waits to be read, so the
    // measurement starts from a report made after the limit took hold, not
    // from the byte count in the report that triggered it.
    let mut set: Option<Instant> = None;
    let mut base: Option<(Instant, u64)> = None;
    let mut after = None;
    let out = run_with(&dl(cfg()), Request::new(srv.file_url(), dir.path()), |ev, c| {
        let Event::Progress(p) = ev else { return };
        match (set, base) {
            (None, _) if p.downloaded > 0 => {
                c.set_rate_limit(NonZeroU32::new(1 << 20));
                set = Some(Instant::now());
            }
            (Some(t), None) if t.elapsed() >= Duration::from_millis(300) => {
                base = Some((Instant::now(), p.downloaded));
            }
            (_, Some((t, at))) if t.elapsed() >= Duration::from_secs(2) && after.is_none() => {
                after = Some(p.downloaded - at);
                c.pause();
            }
            _ => {}
        }
    })
    .await;
    assert!(matches!(out.result, Err(Error::Paused)), "{:?}", out.result);
    // Two seconds at 1 MiB/s, plus at most the limiter's half-second burst.
    let got = after.expect("the 64 MiB download finished despite the limit");
    assert!(got < 4 << 20, "{got} bytes in 2 s after limiting to 1 MiB/s");
}

#[tokio::test]
async fn adaptive_adds_connections_when_it_helps() {
    let srv = TestServer::start(Behavior {
        throttle: Some(1 << 20),
        ..Behavior::sized(24 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let c = Config {
        adaptive: true,
        adapt_interval: Duration::from_millis(400),
        connections: 2,
        ..cfg()
    };
    let out = run(&dl(c), Request::new(srv.file_url(), dir.path())).await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    let max_target = out
        .events
        .iter()
        .filter_map(|e| match e {
            Event::ConnectionsChanged { target } => Some(*target),
            _ => None,
        })
        .max()
        .unwrap_or(2);
    assert!(
        max_target >= 4,
        "{:#?}",
        out.events
            .iter()
            .filter(|e| matches!(e, Event::ConnectionsChanged { .. }))
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn adaptive_growth_stops_at_per_host_limit() {
    let srv = TestServer::start(Behavior {
        throttle: Some(1 << 20),
        ..Behavior::sized(24 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let c = Config {
        adaptive: true,
        adapt_interval: Duration::from_millis(300),
        connections: 2,
        per_host_connections: 5,
        ..cfg()
    };
    let out = run(&dl(c), Request::new(srv.file_url(), dir.path())).await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    let targets: Vec<usize> = out
        .events
        .iter()
        .filter_map(|e| match e {
            Event::ConnectionsChanged { target } => Some(*target),
            _ => None,
        })
        .collect();
    assert_eq!(targets.iter().max(), Some(&5), "{targets:?}");
    // 2 -> 3 -> 4 -> 5: growth is multiplicative but clamped to the limit.
    assert_eq!(&targets[..3], &[3, 4, 5], "{targets:?}");
}

#[tokio::test]
async fn adaptive_undoes_growth_that_does_not_help() {
    // The link is saturated: 4 MiB/s total no matter how many connections.
    let srv = TestServer::start(Behavior {
        total_throttle: Some(4 << 20),
        ..Behavior::sized(16 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let c = Config {
        adaptive: true,
        adapt_interval: Duration::from_millis(300),
        connections: 4,
        per_host_connections: 16,
        ..cfg()
    };
    let out = run(&dl(c), Request::new(srv.file_url(), dir.path())).await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    let targets: Vec<usize> = out
        .events
        .iter()
        .filter_map(|e| match e {
            Event::ConnectionsChanged { target } => Some(*target),
            _ => None,
        })
        .collect();
    // Tries 6, sees no gain, goes back to 4. Later re-probes add at most one.
    assert_eq!(&targets[..2], &[6, 4], "{targets:?}");
    assert!(targets.iter().all(|&t| t <= 6), "{targets:?}");
}

#[tokio::test]
async fn adaptive_backs_off_on_429() {
    // Request 0 is the probe; the four initial segment requests get 429.
    let srv = TestServer::start(Behavior {
        too_many: 1..5,
        retry_after_secs: 0,
        throttle: Some(2 << 20),
        ..Behavior::sized(16 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let c = Config {
        adaptive: true,
        adapt_interval: Duration::from_millis(300),
        connections: 4,
        ..cfg()
    };
    let out = run(&dl(c), Request::new(srv.file_url(), dir.path())).await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    let first_change = out.events.iter().find_map(|e| match e {
        Event::ConnectionsChanged { target } => Some(*target),
        _ => None,
    });
    assert_eq!(first_change, Some(3), "429 should remove a connection first");
}

/// Uneven per-connection speeds: one slow connection decides the finish time
/// for a fixed split, but not with work stealing.
#[tokio::test]
async fn work_stealing_beats_fixed_split() {
    async fn timed(steal: bool) -> Duration {
        let srv = TestServer::start(Behavior {
            uneven: vec![8 << 20, 8 << 20, 8 << 20, 512 << 10],
            ..Behavior::sized(8 << 20)
        })
        .await;
        let dir = tempfile::tempdir().unwrap();
        let c = Config {
            work_stealing: steal,
            min_segment_size: 256 << 10,
            ..cfg()
        };
        let start = Instant::now();
        let out = run(&dl(c), Request::new(srv.file_url(), dir.path()).connections(4)).await;
        assert_eq!(sha_file(out.path()), srv.sha256());
        start.elapsed()
    }
    let fixed = timed(false).await;
    let stealing = timed(true).await;
    // Fixed: the 2 MiB slow segment takes ~4 s. Stealing: well under half.
    assert!(fixed >= Duration::from_millis(3500), "fixed {fixed:?}");
    assert!(stealing * 2 < fixed, "stealing {stealing:?} vs fixed {fixed:?}");
}

#[tokio::test]
async fn slow_connection_is_replaced() {
    // The 4th body response is very slow; after the slow window, the
    // monitor reconnects it and the new connection is fast.
    let srv = TestServer::start(Behavior {
        uneven: vec![
            1 << 20,
            1 << 20,
            1 << 20,
            32 << 10,
            1 << 20,
            1 << 20,
            1 << 20,
            1 << 20,
        ],
        ..Behavior::sized(8 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let c = Config {
        work_stealing: false,
        slow_window: Duration::from_secs(1),
        ..cfg()
    };
    let start = Instant::now();
    let out = run(&dl(c), Request::new(srv.file_url(), dir.path()).connections(4)).await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    // Without replacement the slow 2 MiB segment would take ~64 s.
    assert!(start.elapsed() < Duration::from_secs(8), "{:?}", start.elapsed());
}

#[tokio::test]
async fn mismatched_content_range_fails_only_that_segment() {
    // Bodies are correct, but the headers claim a different range. Writing
    // them at the claimed offset would corrupt the file, so each such
    // response must be rejected and its segment retried.
    let srv = TestServer::start(Behavior {
        bad_range_first: 3,
        ..Behavior::sized(8 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dl(cfg()),
        Request::new(srv.file_url(), dir.path()).connections(4),
    )
    .await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert!(srv.stats().bad_ranges.load(Ordering::SeqCst) >= 3);
    let rejected =
        out.count(|e| matches!(e, Event::Retrying { reason, .. } if reason.contains("invalid range")));
    assert!(rejected >= 3, "{:#?}", out.events);
}

#[tokio::test]
async fn expired_link_at_probe_is_refreshed() {
    let srv = TestServer::start(Behavior {
        token: Some("fresh".into()),
        ..Behavior::sized(2 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let fresh = format!("{}?token=fresh", srv.file_url());
    let hook: rdm_core::RefreshHook = Arc::new(move || {
        let u = fresh.clone();
        Box::pin(async move { Some(u) })
    });
    let req = Request::new(format!("{}?token=stale", srv.file_url()), dir.path()).refresh_url(hook);
    let out = run(&dl(cfg()), req).await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert_eq!(out.count(|e| matches!(e, Event::UrlRefreshed)), 1);
}

#[tokio::test]
async fn refresh_hook_returning_none_fails_clearly() {
    let srv = TestServer::start(Behavior {
        token: Some("fresh".into()),
        ..Behavior::sized(1000)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let hook: rdm_core::RefreshHook = Arc::new(|| Box::pin(async { None }));
    let req = Request::new(srv.file_url(), dir.path()).refresh_url(hook);
    let out = run(&dl(cfg()), req).await;
    assert!(
        matches!(out.result, Err(Error::LinkExpired(403))),
        "{:?}",
        out.result
    );
}

#[tokio::test]
async fn state_file_never_contains_url_secrets() {
    let srv = TestServer::start(Behavior {
        token: Some("s3cr3t-token".into()),
        throttle: Some(2 << 20),
        ..Behavior::sized(8 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let base = srv.file_url().replace("http://", "http://alice:hunter2@");
    let url = format!("{base}?token=s3cr3t-token");
    let d = dl(cfg());
    let out = run_with(
        &d,
        Request::new(url.clone(), dir.path()).connections(4),
        |ev, c| {
            if let Event::Progress(p) = ev
                && p.downloaded >= 2 << 20
            {
                c.pause();
            }
        },
    )
    .await;
    assert!(matches!(out.result, Err(Error::Paused)), "{:?}", out.result);
    let state = std::fs::read_to_string(dir.path().join("file.part.rdm")).unwrap();
    for secret in ["s3cr3t-token", "hunter2", "alice"] {
        assert!(!state.contains(secret), "state file leaks `{secret}`: {state}");
    }
    // The hashed identity still lets the same request resume.
    srv.update(|b| b.throttle = None);
    let out = run(&d, Request::new(url, dir.path())).await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert_eq!(out.count(|e| matches!(e, Event::Restarted { .. })), 0);
}

#[tokio::test]
async fn unknown_size_with_ranges_continues_after_drops() {
    // Ranges work but the size is never revealed: one stream, and each
    // dropped connection continues where it stopped instead of restarting.
    let srv = TestServer::start(Behavior {
        hide_total: true,
        drop_first: 3,
        ..Behavior::sized(6 << 20)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &dl(cfg()),
        Request::new(srv.file_url(), dir.path()).connections(4),
    )
    .await;
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert!(
        out.count(|e| matches!(
            e,
            Event::Started {
                total: None,
                ranges: false,
                ..
            }
        )) == 1
    );
    assert_eq!(out.count(|e| matches!(e, Event::Retrying { .. })), 3);
    // Only the first GET was a full response; the three retries were ranges.
    assert_eq!(srv.stats().full_responses.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn unknown_size_resume_detects_changed_file() {
    let srv = Arc::new(
        TestServer::start(Behavior {
            hide_total: true,
            drop_first: 1,
            ..Behavior::sized(6 << 20)
        })
        .await,
    );
    let dir = tempfile::tempdir().unwrap();
    // A slow backoff leaves time to change the file before the retry.
    let mut c = cfg();
    c.backoff.base = Duration::from_millis(600);
    c.backoff.cap = Duration::from_millis(600);
    let s2 = srv.clone();
    let out = run_with(&dl(c), Request::new(srv.file_url(), dir.path()), move |ev, _| {
        if matches!(ev, Event::Retrying { .. }) {
            s2.update(|b| b.version += 1);
        }
    })
    .await;
    // The retry sent If-Range with the old ETag, got the whole new file,
    // and started over: the result is entirely the new version.
    assert_eq!(sha_file(out.path()), srv.sha256());
    assert_eq!(srv.stats().full_responses.load(Ordering::SeqCst), 2);
}

/// The speed shown for a limited download stays near the limit. Eight
/// connections sharing a 2 MiB/s limit take turns in bursts; the speed used
/// to be worked out over a quarter second and showed up to 7.5 MiB/s.
#[tokio::test(flavor = "multi_thread")]
async fn a_limited_download_shows_a_steady_speed() {
    let srv = TestServer::start(Behavior::sized(64 << 20)).await;
    let dir = tempfile::tempdir().unwrap();
    let mut c = cfg();
    c.connections = 8;
    c.progress_interval = Duration::from_millis(250);
    let limit = 2u32 << 20;
    let mut start = None;
    let mut shown = Vec::new();
    let _ = run_with(
        &dl(c),
        Request::new(srv.file_url(), dir.path()).rate_limit(NonZeroU32::new(limit).unwrap()),
        |ev, ctl| {
            let Event::Progress(p) = ev else { return };
            if p.downloaded == 0 {
                return;
            }
            let t = start.get_or_insert_with(Instant::now).elapsed();
            if t > Duration::from_secs(4) {
                shown.push(p.bytes_per_sec);
            }
            if t > Duration::from_secs(7) {
                ctl.cancel();
            }
        },
    )
    .await;
    assert!(shown.len() > 5, "{shown:?}");
    let max = shown.iter().cloned().fold(0.0, f64::max);
    assert!(
        max < 1.5 * f64::from(limit),
        "shown up to {:.2} MiB/s for a 2 MiB/s limit",
        max / 1048576.0
    );
}

/// The limit shared by all jobs can change while they run.
#[tokio::test(flavor = "multi_thread")]
async fn the_shared_limit_changes_while_downloading() {
    let srv = TestServer::start(Behavior::sized(8 << 20)).await;
    let dir = tempfile::tempdir().unwrap();
    let mut c = cfg();
    c.global_rate_limit = NonZeroU32::new(256 << 10);
    let d = dl(c);
    let t = Instant::now();
    let (_control, _rx, handle) = d.start(Request::new(srv.file_url(), dir.path())).into_parts();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!handle.is_finished(), "8 MiB came through a 256 KiB/s limit");
    d.set_global_rate_limit(None);
    let path = handle.await.unwrap().unwrap();
    assert_eq!(sha_file(&path), srv.sha256());
    assert!(t.elapsed() < Duration::from_secs(15), "{:?}", t.elapsed());
}

/// Two downloads from one site, capped at 2, never use more than 2
/// connections between them, even with the adaptive controller on.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_cap_is_shared_by_a_site() {
    let srv = TestServer::start(Behavior::sized(12 << 20)).await;
    let dir = tempfile::tempdir().unwrap();
    let mut c = cfg();
    c.adaptive = true;
    c.adapt_interval = Duration::from_millis(100);
    let d = dl(c);
    let mut jobs = Vec::new();
    for name in ["a.bin", "b.bin"] {
        let mut req = Request::new(srv.file_url(), dir.path())
            .file_name(name)
            .rate_limit(NonZeroU32::new(6 << 20).unwrap())
            .connections(8);
        req.max_connections = Some(2);
        jobs.push(d.start(req).into_parts());
    }
    let (mut a, mut b) = (0, 0);
    let mut most = 0;
    let (ja, jb) = {
        let mut it = jobs.into_iter();
        (it.next().unwrap(), it.next().unwrap())
    };
    let (mut ra, mut rb) = (ja.1, jb.1);
    loop {
        tokio::select! {
            Some(e) = ra.recv() => if let Event::Progress(p) = e { a = p.connections },
            Some(e) = rb.recv() => if let Event::Progress(p) = e { b = p.connections },
            else => break,
        }
        most = most.max(a).max(b);
    }
    assert!(most <= 2, "one download used {most} connections");
    assert_eq!(sha_file(&ja.2.await.unwrap().unwrap()), srv.sha256());
    assert_eq!(sha_file(&jb.2.await.unwrap().unwrap()), srv.sha256());
    // The two probes may overlap the two transfers for a moment.
    let at_once = srv.stats().max_active.load(Ordering::Relaxed);
    assert!(at_once <= 4, "{at_once} connections at once");
}
