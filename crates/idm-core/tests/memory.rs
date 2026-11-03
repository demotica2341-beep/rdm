//! Memory stays flat: peak heap use is bounded by buffers, not file size.
//!
//! A counting global allocator tracks live bytes for the whole process (the
//! in-process mock server included, which only makes the bound stricter).

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Read;
use std::sync::atomic::{AtomicUsize, Ordering};

use idm_core::{Config, Downloader, NetConfig, NetworkPolicy, Request};
use idm_testserver::{Behavior, TestServer};
use sha2::{Digest, Sha256};

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn grow(n: usize) {
    let now = LIVE.fetch_add(n, Ordering::Relaxed) + n;
    PEAK.fetch_max(now, Ordering::Relaxed);
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            grow(l.size());
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) };
        LIVE.fetch_sub(l.size(), Ordering::Relaxed);
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, l, new) };
        if !q.is_null() {
            if new > l.size() {
                grow(new - l.size());
            } else {
                LIVE.fetch_sub(l.size() - new, Ordering::Relaxed);
            }
        }
        q
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

const MIB: usize = 1 << 20;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn peak_heap_is_independent_of_file_size() {
    let size = 256u64 << 20;
    let srv = TestServer::start(Behavior::sized(size)).await;
    let expected = srv.sha256();
    let dir = tempfile::tempdir().unwrap();
    let cfg = Config {
        network: NetConfig {
            policy: NetworkPolicy::AllowPrivate,
            ..NetConfig::default()
        },
        adaptive: false,
        ..Config::default()
    };
    let dl = Downloader::new(cfg).unwrap();

    let baseline = LIVE.load(Ordering::Relaxed);
    PEAK.store(baseline, Ordering::Relaxed);
    let job = dl.start(Request::new(srv.file_url(), dir.path()).connections(8));
    let path = job.wait().await.expect("download");
    let peak = PEAK.load(Ordering::Relaxed) - baseline;

    // Stream the hash so the check itself does not hold the file.
    let mut f = std::fs::File::open(&path).unwrap();
    let mut h = Sha256::new();
    let mut buf = vec![0u8; MIB];
    loop {
        let n = f.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    assert_eq!(hex::encode(h.finalize()), expected);

    eprintln!(
        "256 MiB over 8 connections: peak heap {:.1} MiB above baseline",
        peak as f64 / MIB as f64
    );
    // 8 workers x 256 KiB write buffers plus HTTP buffers: a few MiB. The
    // bound is generous but still 8x below the file size.
    assert!(peak < 32 * MIB, "peak heap {} MiB", peak / MIB);
}
