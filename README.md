# idm

A segmented, resumable HTTP(S) download engine in Rust, built from
[the build plan](Rust%20Downloader%20Engine%20Build%20Plan.md).

| Crate | What it is |
| --- | --- |
| `crates/idm-core` | The engine. A library with no UI. It takes a `Request` and reports through `Event`s. |
| `crates/idm-cli` | `idm`, a command-line front end. |
| `crates/idm-testserver` | A scriptable mock server (library + binary) for tests and benchmarks. |

`idm-server` and `idm-proto` from the plan are not started yet.

## Use the CLI

```text
cargo build --release
target/release/idm https://example.com/big.iso -o downloads
target/release/idm URL --sha256 <hex> -c 8 --limit 5M
```

Press Ctrl-C to pause. Run the same command again to resume. Loopback and
private-network addresses are refused unless you pass `--allow-private`.

## Use the library

```rust
use idm_core::{Config, Downloader, Event, Request};

let dl = Downloader::new(Config::default())?;
let mut job = dl.start(Request::new(url, "downloads").sha256(hex));
while let Some(ev) = job.events().recv().await {
    if let Event::Progress(p) = ev { /* render */ }
}
let path = job.wait().await?;
```

`job.control()` gives `pause()` (keeps `.part` and state for resume) and
`cancel()` (deletes them).

## How it works

1. **Probe** with `Range: bytes=0-0`. Ranges count as supported only on a
   valid `206` + `Content-Range`. `Accept-Ranges` is ignored.
2. **Plan** segments (`plan.rs`, pure logic, property-tested). The default is
   4 segments of at least 1 MiB.
3. **Pre-allocate** `name.part`. Each worker writes only its own byte range
   with positional writes on a blocking thread. There is no merge step.
4. **Save** `name.part.idm` atomically (temp file + rename) every ~1 s or
   4 MiB, after `fsync` of the data it describes.
5. **Verify** size and optional SHA-256, rename `.part` to the final name,
   delete the state.

Reliability:
- Retries use backoff with jitter and honor `Retry-After`.
- A stalled connection is dropped and only its segment is retried.
- A server that lies about ranges triggers a fallback to one stream.
- `If-Range` on every request detects a changed file, and the download
  restarts from zero rather than mixing versions.
- A refresh hook handles expired signed links.
- Connections per host are capped.
- An idle worker steals half of the largest remaining segment.
- An adaptive connection count reacts to throughput and 429s.
- A connection running far below the median speed is replaced.
- Optional rate limits, and a sequential mode for playback while
  downloading.

Security:
- **SSRF:** `NetworkPolicy::PublicOnly` is checked against *resolved* IPs
  inside the HTTP client's DNS resolver, so the connection goes to the
  validated address (no DNS rebinding). The same check runs on IP literals
  and on every redirect hop.
- **Redirects:** http/https only, capped at 10.
- **No proxies.**
- **Filenames:** server-supplied names are sanitized (separators, `..`,
  control characters, Windows reserved names, length), and the final path
  must sit directly in the target folder.
- **Logs** strip userinfo and query strings from URLs.

## Tests

```text
cargo test --workspace                       # ~100 tests, ~55 s
IDM_CRASH_ITERS=100 cargo test -p idm-cli --test crash -- --nocapture
cargo test --release -p idm-core --test perf -- --ignored --nocapture --test-threads=1
```

See [bench/RESULTS.md](bench/RESULTS.md) for recorded numbers.

## Known limitations

- Downloads with no `ETag`/`Last-Modified` cannot be resumed safely across
  runs, so they restart from zero.
- A server with no range support gets one stream that restarts from zero on
  any failure. A server with ranges but no reported size gets one stream
  that continues after failures within a run, but cannot resume after the
  process exits (the state file needs a size).
- The state file is JSON next to the download. It stores a hash of the URL,
  not the URL itself. SQLite is planned for the server.
- CI runs on Linux and Windows. macOS is not tested.
