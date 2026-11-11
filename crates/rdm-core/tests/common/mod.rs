#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use rdm_core::{Backoff, Config, Downloader, Event, JobControl, NetConfig, NetworkPolicy, Request, Result};
use sha2::{Digest, Sha256};

/// Fast timeouts and backoff so misbehavior tests run quickly.
pub fn cfg() -> Config {
    Config {
        network: NetConfig {
            policy: NetworkPolicy::AllowPrivate,
            ..NetConfig::default()
        },
        stall_timeout: Duration::from_millis(800),
        backoff: Backoff {
            base: Duration::from_millis(20),
            cap: Duration::from_millis(200),
            max_attempts: 8,
            max_retry_after: Duration::from_secs(2),
            network_retry_for: Duration::from_secs(3),
            network_cap: Duration::from_millis(200),
        },
        progress_interval: Duration::from_millis(50),
        adaptive: false,
        ..Config::default()
    }
}

pub fn sha_file(p: &Path) -> String {
    hex::encode(Sha256::digest(std::fs::read(p).unwrap()))
}

pub struct Outcome {
    pub result: Result<PathBuf>,
    pub events: Vec<Event>,
}

impl Outcome {
    pub fn path(&self) -> &Path {
        match &self.result {
            Ok(p) => p,
            Err(e) => panic!("download failed: {e}; events: {:#?}", self.events),
        }
    }

    pub fn count(&self, f: impl Fn(&Event) -> bool) -> usize {
        self.events.iter().filter(|e| f(e)).count()
    }
}

/// Runs a download to the end, collecting events. `on_event` may pause or
/// cancel through the control.
pub async fn run_with(
    dl: &Downloader,
    req: Request,
    mut on_event: impl FnMut(&Event, &JobControl),
) -> Outcome {
    let job = dl.start(req);
    let (control, mut rx, handle) = job.into_parts();
    let mut events = Vec::new();
    while let Some(ev) = rx.recv().await {
        on_event(&ev, &control);
        events.push(ev);
    }
    let result = handle.await.expect("job task");
    Outcome { result, events }
}

pub async fn run(dl: &Downloader, req: Request) -> Outcome {
    run_with(dl, req, |_, _| {}).await
}

/// Files in a directory, sorted by name.
pub fn list(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}
