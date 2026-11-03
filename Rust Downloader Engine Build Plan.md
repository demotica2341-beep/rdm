# Rust Downloader Engine: Build Plan

Nov 3, 2026 · @Prakhar Mishra

## Goal and scope

The core crate downloads a file from a URL quickly, resumes after any crash, and never writes outside its target folder. Everything else (CLI, server, web UI) is a front end on top of it.

**In scope for the MVP**

- HTTP and HTTPS downloads
- Segmented parallel download using range requests
- Crash-safe resume with a state file
- Retries, backoff, redirects, and stall detection
- Progress events that any front end can render
- Optional checksum verification
- A `Sink` trait with one implementation: local file

**Out of scope for now**

Torrents, FTP/SFTP, HTTP/3, Google Drive sink, site extractors, plugin system, and anything about auth or pairing (that belongs to the server crate).

## Architecture

The engine is a library with no UI and no HTTP server inside it. It takes a job, does the work, and reports progress through events.

```
idm/
├── crates/
│   ├── idm-core/        # this plan
│   │   └── src/
│   │       ├── lib.rs        # public API: Downloader, Job, Event
│   │       ├── probe.rs      # HEAD/range probe: size, validators, range support, filename
│   │       ├── plan.rs       # splits [0, size) into segments (pure, easy to test)
│   │       ├── worker.rs     # one segment: request, stream, write at offset
│   │       ├── state.rs      # state file read/write, atomic saves
│   │       ├── retry.rs      # backoff, error classification
│   │       ├── net.rs        # client builder, DNS policy (SSRF), redirects
│   │       ├── sink.rs       # Sink trait + LocalFile sink
│   │       └── event.rs      # progress and lifecycle events
│   ├── idm-cli/
│   ├── idm-server/
│   └── idm-proto/
```

**How one download flows**

1. Probe the URL: final URL after redirects, size, `ETag`/`Last-Modified`, whether ranges work, suggested filename.
2. Plan segments from the size (or a single stream if size or ranges are unknown).
3. Pre-allocate the file and create the state file.
4. Run workers concurrently; each writes its bytes at the right offset.
5. Save progress to the state file every second or so.
6. When every segment is complete, verify size (and checksum if given), rename `.part` to the final name, delete the state file.

**Design rules**

- `plan.rs` is pure logic with no I/O, so it can be property-tested hard.
- Workers never share a lock on the file; each writes only its own byte range.
- The core emits events (`Started`, `Progress`, `SegmentDone`, `Retrying`, `Finished`, `Failed`) over a channel. It never prints anything.

## Phase 1: single-connection download

Get one correct, boring download working end to end before adding any parallelism.

- Build the HTTP client (`reqwest` with rustls, streaming bodies, sane timeouts).
- Implement the probe: follow redirects, read `Content-Length`, `ETag`, `Last-Modified`, `Accept-Ranges`, and `Content-Disposition`.
- Stream the body to `name.part`, then rename to the final name on success.
- Emit `Progress` events at a fixed interval (for example every 250 ms), not per chunk.
- Add cancel and pause through a `CancellationToken`.
- Choose the filename: `Content-Disposition` (including `filename*`), else the last URL path segment, then sanitize it (see Security).

**Done when:** a 1 GB file from a local test server downloads with a matching SHA-256, memory stays flat (a few MB, not 1 GB), and cancel leaves no corrupt final file.

## Phase 2: segmented parallel download

Split the file into byte ranges and fetch them at the same time. This is where most of the speed comes from.

- **Detect range support honestly.** Send `Range: bytes=0-0` and require a `206` with a valid `Content-Range`. Do not trust `Accept-Ranges` alone.
- **Plan segments.** Start with 4 segments, minimum segment size 1 MiB, so small files stay on one connection.
- **Pre-allocate** the `.part` file with `set_len`, then let each worker write at its own offset (`FileExt::write_all_at` on Unix, `seek_write` on Windows). There is no merge step at the end.
- **Buffer writes** in roughly 256 KiB chunks per worker, and run blocking file writes through `spawn_blocking` or a dedicated writer thread so async tasks never stall on disk.
- **Validate every response.** Check status is `206`, the `Content-Range` matches what you asked for, and the byte count matches. A mismatch fails that segment, not the whole job.
- Track per-segment progress and aggregate it into one `Progress` event.

**Done when:** a 1 GB file split across 8 connections matches its SHA-256, and on a mock server that throttles each connection to 5 MB/s, total speed is close to 8 times a single connection.

## Phase 3: crash-safe resume

A download must survive `kill -9`, a power cut, or a reboot, and never produce a file that mixes two versions of the source.

- **State file** next to the `.part` file (`name.part.idm`, JSON to start, SQLite later in the server). It stores: original URL, final URL, `ETag`, `Last-Modified`, total size, and a table of segments with start, end, and bytes completed.
- **Atomic saves:** write to a temp file, then rename over the old state file, so a crash never leaves it half-written.
- **Save cadence:** every \~1 second or every few MiB, whichever comes first. Only count bytes as done after they were written to the file.
- **Validate on resume:** send `If-Range` with the saved `ETag` (or `Last-Modified`). If the server answers `200` instead of `206`, or the size changed, the file changed: restart from zero and emit an event saying so.
- **fsync policy:** `fsync` the data file before saving progress that depends on it, and again before the final rename.
- **Corrupt or missing state:** fall back to a fresh download rather than guessing.

**Done when:** a test that kills the process at 100 random moments and resumes each time always ends with a file whose SHA-256 matches the source.

## Phase 4: reliability

Real servers misbehave. This phase makes the engine robust against them.

- **Retries:** exponential backoff with jitter (for example base 500 ms, cap 30 s, up to 8 attempts). Retry on timeouts, connection resets, `429`, and `5xx`. Honor `Retry-After`.
- **Error classes:** `404` and `410` fail immediately. `403` or `401` mid-download usually means an expired signed link, so call a user-supplied "refresh URL" hook if one exists, otherwise fail clearly.
- **Stall detection:** if a connection delivers no bytes for \~30 seconds, drop it and retry that segment only.
- **Redirects:** cap at 10, allow only `http` and `https`, and re-validate each hop (see Security).
- **Servers that lie:** if a range request returns `200` with the full body, stop segmenting and fall back to a single stream.
- **Unknown size** (chunked responses): single stream, no resume unless the server supports ranges.
- **Compression:** request `Accept-Encoding: identity` so byte offsets match the real file.
- **Per-host limits:** cap simultaneous connections to one host (default 8) so you do not trigger bans.
- **Clear failure reasons:** every failure becomes a typed error (`thiserror`) that front ends can show to a person.

**Done when:** the mock server's misbehavior suite (dropped connections, `429`, lying ranges, stalled streams, expired links) passes with correct final files.

## Phase 5: adaptive speed and work stealing

Do this only after Phases 1 to 4 are solid. It is the optimization that makes the engine feel fast on real networks.

- **Adaptive connections:** start with 4. Add a connection when total throughput grew by more than \~10% after the last addition, up to a cap (default 16). Remove one when `429` responses appear or throughput stops improving.
- **Work stealing:** when a worker finishes its segment, find the segment with the most bytes remaining and split it in half, giving the second half to the idle worker. Do not split below a minimum size (about 1 MiB).
- **Rate limiting:** a global token bucket (the `governor` crate) plus an optional per-download limit.
- **Slow-connection replacement:** if one segment runs at less than a quarter of the median speed for 10 seconds, restart it on a new connection.
- **Sequential mode:** an option that fetches segments front to back, so a video can play while it downloads.

**Done when:** on a mock server with uneven per-connection speeds, work stealing cuts total time against a fixed split, and the benchmark numbers are recorded in the repo.

## Security requirements

Build these into the core from the start. A local CLI can relax some of them, but the server must have them all.

- **SSRF protection:** a network policy in `net.rs` with two modes, `PublicOnly` (default for the server) and `AllowPrivate` (opt-in for the local CLI). In `PublicOnly`, block loopback (`127.0.0.0/8`, `::1`), private ranges (`10/8`, `172.16/12`, `192.168/16`, `fc00::/7`), link-local (`169.254/16`, which includes cloud metadata, and `fe80::/10`), and IPv4-mapped IPv6 forms of all of these.
- **Check the resolved IP, not the hostname.** Use a custom DNS resolver in the HTTP client, validate the address, and connect to that exact address. This prevents DNS rebinding.
- **Re-check on every redirect hop,** and allow only `http` and `https` schemes.
- **Path traversal:** never use a server-supplied filename as a path. Strip directory separators and `..`, remove control characters, block Windows reserved names (`CON`, `NUL`, `COM1`), limit length, then confirm the final path's parent is the download directory.
- **Resource limits:** maximum file size, maximum segments and connections, redirect cap, per-request timeouts, and a free-disk check before pre-allocating.
- **Never log URLs with embedded credentials or tokens** (strip query strings and userinfo in logs).
- **Zip and archive handling** is out of scope for the core, so nothing is auto-extracted.

## Testing and benchmarking

The test server is the most valuable thing you will build, because it makes every failure repeatable.

**Mock server behaviors** (a small `axum` or `hyper` server inside the test crate, generating bytes on the fly so no huge fixtures are stored):

- Normal ranges, no range support, and a server that claims ranges but returns `200`
- Connection dropped at a random byte offset
- Slow and stalled streams
- `429` with `Retry-After`, and intermittent `503`
- `ETag` that changes between resume attempts
- Redirect chains, including a redirect to a private IP
- Hostile filenames (`../../x`, `CON`, very long names)

**Test types**

- **Property tests** (`proptest`) on `plan.rs`: segments always cover `[0, size)` exactly, never overlap, and respect the minimum size.
- **Integration tests:** every behavior above, ending in a SHA-256 comparison.
- **Crash tests:** spawn the downloader as a subprocess, kill it at random times, resume, and verify the file.
- **Benchmarks:** compare against `curl` and `aria2c -x16` on the same throttled local server and on one real-world file. Record throughput, CPU, and peak memory, and commit the results with the exact commands used.
- **CI:** run `cargo fmt --check`, `cargo clippy -- -D warnings`, and `cargo test` on Linux, macOS, and Windows.

## Crates, milestones, and Claude Code prompts

**Crates to start with**

| Purpose | Crate |
| --- | --- |
| Async runtime | `tokio` |
| HTTP client (rustls, streaming) | `reqwest` |
| Streams and bytes | `futures`, `bytes` |
| Cancellation | `tokio-util` (`CancellationToken`) |
| Errors | `thiserror` in core, `anyhow` in CLI |
| State serialization | `serde`, `serde_json` |
| Logging | `tracing` |
| Rate limiting | `governor` |
| Hashing | `sha2` |
| Retry jitter | `rand` |
| HTTP dates and URLs | `httpdate`, `url` |
| Testing | `axum` or `wiremock`, `proptest`, `tempfile` |

**Milestones**

| Milestone | Done when |
| --- | --- |
| M1: Phase 1 | 1 GB download matches SHA-256, flat memory, clean cancel |
| M2: Phase 2 | 8-segment download matches SHA-256 and scales on a throttled mock |
| M3: Phase 3 | 100 random-kill resumes all end with a correct file |
| M4: Phase 4 | Misbehaving-server suite passes |
| M5: Security | SSRF and filename tests pass, including DNS rebinding and redirect to private IP |
| M6: Phase 5 | Work stealing beats fixed split; benchmarks committed |

Do them in order and commit after each. M5 can overlap with M4, but do not leave it for last.

**Prompts for Claude Code, one per slice**

1. "Create the `idm-core` crate with the module layout in this plan. Only stubs and types, no logic. Make it compile."
2. "Implement `probe.rs` and a single-connection download to a `.part` file with progress events. Add a test against a local mock server."
3. "Implement `plan.rs` as pure logic with `proptest` tests that segments cover the range exactly and never overlap."
4. "Implement segmented download with pre-allocation and positional writes. Verify every `206` response and `Content-Range`."
5. "Implement the state file with atomic saves and resume using `If-Range`. Write a crash test that kills the process at random times."
6. "Add retries with backoff and jitter, stall detection, and fallback when the server lies about ranges. Extend the mock server to cover each case."
7. "Add the `NetworkPolicy` with a custom DNS resolver, redirect re-validation, and filename sanitization, with tests for each attack."
8. "Add work stealing and adaptive connection count, then add a benchmark comparing against `curl` and `aria2c`."

After each prompt: run the tests, read the diff yourself, then commit.
