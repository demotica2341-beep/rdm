//! Discovers size, validators, range support, and a suggested filename.

use percent_encoding::percent_decode_str;
use reqwest::StatusCode;
use reqwest::header::{self, HeaderMap, HeaderValue};
use url::Url;

use crate::error::{Error, Result};
use crate::net::{HttpClient, status_error};

/// What the server told us about the resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeResult {
    /// URL after following redirects.
    pub final_url: Url,
    /// Total size, if known.
    pub size: Option<u64>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    /// True only if a `Range: bytes=0-0` request came back as a valid `206`
    /// that also gave the total size. Required for segmented downloads.
    pub ranges: bool,
    /// The server honors ranges but would not say how big the file is
    /// (`Content-Range: bytes 0-0/*`). Segments cannot be planned, but a
    /// single stream can continue from where it stopped.
    pub ranges_unknown_size: bool,
    /// Filename from `Content-Disposition`, unsanitized.
    pub disposition_name: Option<String>,
}

impl ProbeResult {
    /// The validator to send in `If-Range`. Weak ETags are not allowed there,
    /// so fall back to `Last-Modified`.
    pub fn if_range(&self) -> Option<&str> {
        match &self.etag {
            Some(e) if !e.starts_with("W/") => Some(e),
            _ => self.last_modified.as_deref(),
        }
    }
}

/// Probes `url` with a one-byte range request.
///
/// We do not trust `Accept-Ranges`: range support counts only when the server
/// answers `206` with a matching `Content-Range`.
pub async fn probe(client: &HttpClient, url: &Url) -> Result<ProbeResult> {
    let mut headers = HeaderMap::new();
    headers.insert(header::RANGE, HeaderValue::from_static("bytes=0-0"));
    let (final_url, resp) = client.get(url, &headers).await?;
    let h = resp.headers();
    let etag = header_str(h, header::ETAG);
    let last_modified = header_str(h, header::LAST_MODIFIED);
    let disposition_name = header_str(h, header::CONTENT_DISPOSITION)
        .as_deref()
        .and_then(parse_content_disposition);

    let (size, ranges, ranges_unknown_size) = match resp.status() {
        StatusCode::PARTIAL_CONTENT => {
            match header_str(h, header::CONTENT_RANGE)
                .as_deref()
                .and_then(parse_content_range)
            {
                Some(ContentRange {
                    start: 0,
                    end: 0,
                    total: Some(total),
                }) => (Some(total), true, false),
                // Valid 206 but unknown total: no segments, but resumable.
                Some(ContentRange {
                    start: 0,
                    end: 0,
                    total: None,
                }) => (None, false, true),
                _ => return Err(Error::RangeMismatch("probe got a bad Content-Range".into())),
            }
        }
        StatusCode::RANGE_NOT_SATISFIABLE => {
            // `bytes */0` means an empty file.
            match header_str(h, header::CONTENT_RANGE).as_deref() {
                Some(v) if v.trim() == "bytes */0" => (Some(0), false, false),
                _ => return Err(status_error(&resp)),
            }
        }
        StatusCode::OK => {
            let identity = h
                .get(header::CONTENT_ENCODING)
                .is_none_or(|v| v.as_bytes().eq_ignore_ascii_case(b"identity"));
            let len = if identity { resp.content_length() } else { None };
            (len, false, false)
        }
        s if s.is_success() => (None, false, false),
        _ => return Err(status_error(&resp)),
    };
    // Dropping the response closes the connection without reading the body.
    drop(resp);
    Ok(ProbeResult {
        final_url,
        size,
        etag,
        last_modified,
        ranges,
        ranges_unknown_size,
        disposition_name,
    })
}

fn header_str(h: &HeaderMap, name: header::HeaderName) -> Option<String> {
    h.get(name)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_owned())
}

/// A parsed `Content-Range: bytes start-end/total` (end inclusive).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentRange {
    pub start: u64,
    pub end: u64,
    pub total: Option<u64>,
}

pub fn parse_content_range(v: &str) -> Option<ContentRange> {
    let rest = v.trim().strip_prefix("bytes")?.trim_start();
    let (range, total) = rest.split_once('/')?;
    let (start, end) = range.trim().split_once('-')?;
    let start: u64 = start.trim().parse().ok()?;
    let end: u64 = end.trim().parse().ok()?;
    let total = match total.trim() {
        "*" => None,
        t => Some(t.parse().ok()?),
    };
    if end < start || total.is_some_and(|t| end >= t) {
        return None;
    }
    Some(ContentRange { start, end, total })
}

/// Extracts the filename from a `Content-Disposition` value, preferring the
/// RFC 5987 `filename*` form.
pub fn parse_content_disposition(v: &str) -> Option<String> {
    let mut plain = None;
    let mut extended = None;
    for part in split_params(v).into_iter().skip(1) {
        let Some((k, val)) = part.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = val.trim();
        if key == "filename*" {
            // charset'lang'percent-encoded
            let mut it = val.splitn(3, '\'');
            let (charset, _lang, enc) = (it.next()?, it.next(), it.next());
            if let Some(enc) = enc {
                let bytes: Vec<u8> = percent_decode_str(enc).collect();
                let s = if charset.eq_ignore_ascii_case("utf-8") {
                    String::from_utf8(bytes).ok()
                } else {
                    // ISO-8859-1: each byte is one code point.
                    Some(bytes.iter().map(|&b| b as char).collect())
                };
                extended = s.filter(|s| !s.is_empty());
            }
        } else if key == "filename" {
            plain = Some(unquote(val)).filter(|s| !s.is_empty());
        }
    }
    extended.or(plain)
}

/// Splits on `;` outside of quoted strings.
fn split_params(v: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut in_quotes, mut escaped, mut start) = (false, false, 0);
    for (i, c) in v.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => {
                out.push(&v[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&v[start..]);
    out
}

fn unquote(v: &str) -> String {
    match v.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        Some(inner) => {
            let mut out = String::with_capacity(inner.len());
            let mut chars = inner.chars();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    if let Some(n) = chars.next() {
                        out.push(n);
                    }
                } else {
                    out.push(c);
                }
            }
            out
        }
        None => v.to_owned(),
    }
}

/// The last non-empty path segment of a URL, percent-decoded.
pub fn name_from_url(url: &Url) -> Option<String> {
    let seg = url.path_segments()?.rev().find(|s| !s.is_empty())?;
    let decoded = percent_decode_str(seg).decode_utf8_lossy().into_owned();
    Some(decoded).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_range() {
        assert_eq!(
            parse_content_range("bytes 0-0/1234"),
            Some(ContentRange {
                start: 0,
                end: 0,
                total: Some(1234)
            })
        );
        assert_eq!(
            parse_content_range("bytes 10-19/*"),
            Some(ContentRange {
                start: 10,
                end: 19,
                total: None
            })
        );
        assert_eq!(parse_content_range("bytes 5-4/10"), None);
        assert_eq!(parse_content_range("bytes 0-10/10"), None);
        assert_eq!(parse_content_range("items 0-1/2"), None);
        assert_eq!(parse_content_range("bytes */10"), None);
    }

    #[test]
    fn content_disposition() {
        let p = parse_content_disposition;
        assert_eq!(p("attachment; filename=\"a b.txt\"").as_deref(), Some("a b.txt"));
        assert_eq!(p("attachment; filename=plain.bin").as_deref(), Some("plain.bin"));
        assert_eq!(
            p("attachment; filename=\"fallback.txt\"; filename*=UTF-8''%E2%82%AC%20rates.txt").as_deref(),
            Some("€ rates.txt")
        );
        assert_eq!(
            p("attachment; filename*=iso-8859-1'en'%A3.txt").as_deref(),
            Some("£.txt")
        );
        assert_eq!(
            p("attachment; filename=\"semi;colon.txt\"").as_deref(),
            Some("semi;colon.txt")
        );
        assert_eq!(
            p("attachment; filename=\"q\\\"uote\"").as_deref(),
            Some("q\"uote")
        );
        assert_eq!(p("inline").as_deref(), None);
    }

    #[test]
    fn url_names() {
        let u = |s| Url::parse(s).unwrap();
        assert_eq!(
            name_from_url(&u("http://x/a/b/file%20one.zip?x=1")).as_deref(),
            Some("file one.zip")
        );
        assert_eq!(name_from_url(&u("http://x/dir/")).as_deref(), Some("dir"));
        assert_eq!(name_from_url(&u("http://x/")), None);
    }

    #[test]
    fn if_range_skips_weak_etags() {
        let mut r = ProbeResult {
            final_url: Url::parse("http://x/").unwrap(),
            size: None,
            etag: Some("W/\"abc\"".into()),
            last_modified: Some("Wed, 21 Oct 2015 07:28:00 GMT".into()),
            ranges: true,
            ranges_unknown_size: false,
            disposition_name: None,
        };
        assert_eq!(r.if_range(), r.last_modified.as_deref());
        r.etag = Some("\"strong\"".into());
        assert_eq!(r.if_range(), Some("\"strong\""));
    }

    proptest::proptest! {
        #[test]
        fn header_parsers_never_panic(v in r"\PC{0,200}") {
            let _ = parse_content_disposition(&v);
            if let Some(cr) = parse_content_range(&v) {
                proptest::prop_assert!(cr.start <= cr.end);
                if let Some(t) = cr.total {
                    proptest::prop_assert!(cr.end < t);
                }
            }
        }

        #[test]
        fn content_range_roundtrip(start in 0u64..u64::MAX / 4, len in 0u64..(1 << 40), extra in 1u64..(1 << 40)) {
            let end = start + len;
            let total = end + extra;
            let parsed = parse_content_range(&format!("bytes {start}-{end}/{total}"));
            proptest::prop_assert_eq!(parsed, Some(ContentRange { start, end, total: Some(total) }));
        }

        #[test]
        fn disposition_filename_star_roundtrip(name in r"[a-zA-Z0-9 ._()\u{e9}\u{20ac}-]{1,60}") {
            let enc = percent_encoding::utf8_percent_encode(&name, percent_encoding::NON_ALPHANUMERIC);
            let v = format!("attachment; filename=\"fallback\"; filename*=UTF-8''{enc}");
            proptest::prop_assert_eq!(parse_content_disposition(&v), Some(name));
        }
    }
}
