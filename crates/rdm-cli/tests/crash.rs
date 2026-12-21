//! Kills the downloader at random moments and checks that resuming always
//! ends with the right bytes.
//!
//! `Child::kill` is SIGKILL on Unix and TerminateProcess on Windows: the
//! process gets no chance to clean up. Iterations default to 20; set
//! `RDM_CRASH_ITERS=100` for the full milestone run.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rdm_testserver::{Behavior, TestServer};
use sha2::{Digest, Sha256};

fn sha_file(p: &Path) -> String {
    hex::encode(Sha256::digest(std::fs::read(p).unwrap()))
}

/// xorshift, seeded from the clock (printed so failures can be replayed).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next() % (hi - lo)
    }
}

fn home() -> &'static Path {
    static HOME: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    HOME.get_or_init(|| tempfile::tempdir().unwrap()).path()
}

fn rdm(url: &str, dir: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_rdm"));
    // Keep the test's runs out of the user's download list.
    c.env("RDM_HOME", home()).env("RDM_NO_NOTIFY", "1");
    c.args([url, "-o"])
        .arg(dir)
        .args(["-c", "4", "--allow-private", "-q", "--stall-timeout", "3"])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    c
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn random_kills_always_resume_to_a_correct_file() {
    let iters: usize = std::env::var("RDM_CRASH_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20);
    let seed = std::env::var("RDM_CRASH_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos() as u64
                | 1
        });
    eprintln!("crash test: {iters} iterations, RDM_CRASH_SEED={seed}");
    let mut rng = Rng(seed);

    // Throttled so the download cannot finish during the kill phase:
    // 4 connections x 256 KiB/s, 64 MiB total.
    let srv = TestServer::start(Behavior {
        throttle: Some(256 << 10),
        ..Behavior::sized(64 << 20)
    })
    .await;
    let url = srv.file_url();
    let expected = srv.sha256();
    let dir = tempfile::tempdir().unwrap();
    let final_path = dir.path().join("file");
    let state_path = dir.path().join("file.part.rdm");

    let mut kills = 0;
    let mut progress = Vec::new();
    let started = Instant::now();
    for _ in 0..iters {
        let mut child = rdm(&url, dir.path()).spawn().unwrap();
        // Kill anywhere from process start-up to a few saves in.
        let wait = Duration::from_millis(rng.range(20, 2500));
        std::thread::sleep(wait);
        match child.try_wait().unwrap() {
            Some(status) => {
                assert!(status.success(), "downloader exited early with {status}");
                break;
            }
            None => {
                child.kill().unwrap();
                child.wait().unwrap();
                kills += 1;
            }
        }
        // A final file may only ever appear once verified.
        if final_path.exists() {
            assert_eq!(
                sha_file(&final_path),
                expected,
                "final file is corrupt after kill {kills}"
            );
        }
        if let Ok(bytes) = std::fs::read(&state_path) {
            let s: serde_json_lite::State = serde_json_lite::parse(&bytes);
            progress.push(s.done);
        }
    }
    eprintln!(
        "{kills} kills in {:?}; saved progress samples: {:?}",
        started.elapsed(),
        &progress[..progress.len().min(10)]
    );
    assert!(
        progress.windows(2).filter(|w| w[1] > w[0]).count() > 0,
        "resume never made progress"
    );

    // Let the last run finish at full speed.
    srv.update(|b| b.throttle = None);
    let status = rdm(&url, dir.path()).status().unwrap();
    assert!(status.success());
    assert_eq!(sha_file(&final_path), expected);
    let mut names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    names.sort();
    assert_eq!(names, vec!["file"]);
}

/// Just enough JSON reading to sum `done` fields without another dependency.
mod serde_json_lite {
    pub struct State {
        pub done: u64,
    }

    pub fn parse(bytes: &[u8]) -> State {
        let s = String::from_utf8_lossy(bytes);
        let done = s
            .match_indices("\"done\":")
            .filter_map(|(i, k)| {
                let rest = &s[i + k.len()..];
                let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
                rest[..end].parse::<u64>().ok()
            })
            .sum();
        State { done }
    }
}
