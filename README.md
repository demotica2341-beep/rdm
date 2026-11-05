# idm

A segmented, resumable HTTP(S) download engine in Rust.

| Crate | What it is |
| --- | --- |
| `crates/idm-core` | The engine. A library with no UI. It takes a `Request` and reports through `Event`s. |
| `crates/idm-cli` | `idm`, a command-line front end. |
| `crates/idm-host` | `idm-host`, a browser Native Messaging host. |
| `extension/` | A Chrome/Edge extension that hands browser downloads to `idm-host`. |
| `crates/idm-testserver` | A scriptable mock server (library + binary) for tests and benchmarks. |

`idm-server` and `idm-proto` from the plan are not started yet.

## Documentation

The [`docs`](docs) folder has the user documentation:

- [Getting started](docs/getting-started.md): build, first download, pause
  and resume, troubleshooting.
- [Command reference](docs/commands.md): every option of `idm`, `idm-host`
  and `idm-testserver`, plus exit codes.
- [Examples](docs/examples.md): ready-to-copy download commands.
- [User guide (PDF)](docs/idm-user-guide.pdf): all of the above as a
  printable document.

## Use the CLI

```text
cargo build --release
target/release/idm https://example.com/big.iso -o downloads
target/release/idm https://example.com/big.iso -o "D:\My Games\big.iso"
target/release/idm URL --sha256 <hex> -c 8 --limit 5M
```

`-o` (also `--output`, `--dir`, `--path`, `-d`) takes a folder, or a full file
path. A path counts as a file when it already exists as a file, or when it
doesn't exist yet and ends in an extension such as `.iso` or `.rar`. An
existing file is never overwritten; idm saves `name (1).ext` next to it.
Folders are created as needed. To force a folder whose name contains a dot,
end it with `\`.

Press Ctrl-C to pause. Run the same command again to resume. Loopback and
private-network addresses are refused unless you pass `--allow-private`.

## Use it from the browser

The extension catches downloads in Chrome, Edge, Brave or Chromium and hands
them to the engine together with the page's cookies, so files behind a login
download too.

1. Build and register the host. This writes a manifest and per-user registry
   keys (`HKCU`, no admin rights needed):
   ```text
   cargo build --release
   target\release\idm-host.exe install
   ```
   Run it again if you move the `.exe`. `idm-host uninstall` removes the
   registration.
2. Open `chrome://extensions` (or `edge://extensions`), turn on **Developer
   mode**, click **Load unpacked**, and pick the `extension` folder. The ID
   shown should be `pknafknpfgklbjopbclhcoadpjdkpngi`. The key in the
   manifest fixes it, and the host only accepts that ID. To allow a different
   ID, use `idm-host install --extension-id <ID>`.
3. Click the idm toolbar icon. It should show the engine version and the
   download folder.

Downloads now go to idm, and the popup shows progress with pause, resume and
cancel. Right-click a link and choose **Download with idm** to send one
directly. Untick *Take over browser downloads* to switch capture off. If the
host isn't running, downloads stay in the browser.

Settings live in `%APPDATA%\idm\host.json` (`~/.config/idm/host.json` on
Linux):

```json
{
  "downloadDir": "C:\\Users\\you\\Downloads",
  "connections": 8,
  "maxConnections": 16,
  "maxJobs": 3,
  "rateLimit": null,
  "allowPrivate": false
}
```

When the browser closes, running downloads pause and save their state.
**Resume** in the popup continues them later.

Safety rules for browser hand-offs (a web page can start a download):
- Only the extension ID in the manifest can start the host. The browser
  enforces this.
- Files are saved only to `downloadDir`. The extension can suggest a name,
  and the engine sanitizes it.
- `Cookie` and `Authorization` go only to the origin they were given for,
  never to a host a redirect points at. They are never written to disk.
- Loopback and LAN addresses stay blocked unless `allowPrivate` is set.
- Engine-controlled headers (`Range`, `Host`, `Proxy-*`, ...) can't be set,
  and a value containing CR/LF is rejected.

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
`cancel()` (deletes them). `Request::header(name, value)` adds request
headers such as cookies. See the safety rules above.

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
cargo test --workspace                       # ~130 tests, ~60 s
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
- The extension can't tell when a download came from a form `POST`. It
  re-fetches with `GET`, which can return the wrong file. Untick *Take over
  browser downloads* for such sites.
- Firefox is not supported yet. Its extension and host manifests differ.
