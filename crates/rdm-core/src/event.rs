//! Progress and lifecycle events. The engine never prints; front ends render
//! these.

use std::path::PathBuf;
use std::time::Duration;

/// A snapshot of overall progress.
#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    /// Bytes received so far (including any resumed from a previous run).
    pub downloaded: u64,
    pub total: Option<u64>,
    /// Smoothed current speed.
    pub bytes_per_sec: f64,
    /// Connections currently transferring.
    pub connections: usize,
}

#[derive(Debug, Clone)]
pub enum Event {
    /// Probing finished and transfer is starting.
    Started {
        file_name: String,
        total: Option<u64>,
        segments: usize,
        /// Bytes already on disk from an earlier run.
        resumed_from: u64,
        ranges: bool,
    },
    /// Emitted at a fixed interval, not per chunk.
    Progress(Progress),
    /// A segment's bytes are all written.
    SegmentDone {
        start: u64,
        end: u64,
    },
    /// A transient failure; the work will be tried again after `delay`.
    Retrying {
        attempt: u32,
        delay: Duration,
        reason: String,
    },
    /// Previous partial data was thrown away and the download began again.
    Restarted {
        reason: String,
    },
    /// The server ignored range requests, so the engine switched to one stream.
    FallbackSingleStream {
        reason: String,
    },
    /// The download URL was replaced through the refresh hook.
    UrlRefreshed,
    /// The adaptive controller changed the target connection count.
    ConnectionsChanged {
        target: usize,
    },
    /// Work was stopped; partial data and state were kept for resume.
    Paused {
        downloaded: u64,
    },
    /// Work was stopped; partial data was deleted.
    Cancelled,
    Finished {
        path: PathBuf,
        bytes: u64,
    },
    Failed {
        error: String,
    },
}
