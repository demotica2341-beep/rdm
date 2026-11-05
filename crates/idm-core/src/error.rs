//! Typed errors that front ends can show to a person.

use std::time::Duration;

/// Everything that can go wrong in a download.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid URL: {0}")]
    InvalidUrl(String),

    #[error("unsupported URL scheme `{0}` (only http and https are allowed)")]
    UnsupportedScheme(String),

    #[error("blocked by network policy: {0}")]
    Blocked(String),

    #[error("too many redirects (limit is {0})")]
    TooManyRedirects(usize),

    #[error("redirect response without a usable Location header")]
    BadRedirect,

    #[error("server answered HTTP {status}")]
    HttpStatus {
        status: u16,
        retry_after: Option<Duration>,
    },

    #[error("the file is not on the server (HTTP {0})")]
    NotFound(u16),

    #[error("the link has expired or access was denied (HTTP {0})")]
    LinkExpired(u16),

    #[error("network error: {0}")]
    Network(String),

    #[error("connection stalled: no data for {0:?}")]
    Stalled(Duration),

    #[error("connection closed early: expected {expected} more bytes")]
    BodyEndedEarly { expected: u64 },

    #[error("server sent an invalid range response: {0}")]
    RangeMismatch(String),

    #[error("server does not honor range requests")]
    RangesNotHonored,

    #[error("the file changed on the server")]
    SourceChanged,

    #[error("size mismatch: expected {expected} bytes, got {actual}")]
    SizeMismatch { expected: u64, actual: u64 },

    #[error("checksum mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch { expected: String, actual: String },

    #[error("invalid checksum: {0}")]
    InvalidChecksum(String),

    #[error("file is too large: {size} bytes exceeds the limit of {limit}")]
    FileTooLarge { size: u64, limit: u64 },

    #[error("not enough disk space: need {needed} bytes, {available} available")]
    InsufficientDisk { needed: u64, available: u64 },

    #[error("unsafe destination: {0}")]
    UnsafePath(String),

    #[error("header `{0}` cannot be set by the caller")]
    InvalidHeader(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("download paused")]
    Paused,

    #[error("download cancelled")]
    Cancelled,

    #[error("internal error: {0}")]
    Internal(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    /// Converts a `reqwest` error without leaking the URL (which may hold tokens).
    pub(crate) fn from_reqwest(err: reqwest::Error) -> Self {
        // A policy rejection inside our DNS resolver surfaces as a connect error.
        let mut source: Option<&(dyn std::error::Error + 'static)> = Some(&err);
        while let Some(e) = source {
            if let Some(b) = e.downcast_ref::<crate::net::BlockedError>() {
                return Error::Blocked(b.0.clone());
            }
            source = e.source();
        }
        let err = err.without_url();
        let mut msg = err.to_string();
        let mut source = std::error::Error::source(&err);
        while let Some(e) = source {
            msg.push_str(": ");
            msg.push_str(&e.to_string());
            source = e.source();
        }
        Error::Network(msg)
    }

    /// The `Retry-After` hint the server attached, if any.
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            Error::HttpStatus { retry_after, .. } => *retry_after,
            _ => None,
        }
    }

    /// True for HTTP 429, which also tells the adaptive controller to back off.
    pub fn is_too_many_requests(&self) -> bool {
        matches!(self, Error::HttpStatus { status: 429, .. })
    }
}
