# rdm

A segmented, resumable HTTP(S) download engine in Rust.

**Download:** the latest release is at
<https://github.com/demotica2341-beep/rdm/releases/latest>. On Windows,
unzip it and double-click `install.cmd`; no Rust needed. Updates install with
`rdm update`.

| Crate | What it is |
| --- | --- |
| `crates/rdm-core` | The engine. A library with no UI. It takes a `Request` and reports through `Event`s. |
| `crates/rdm-cli` | `rdm`, a command-line front end. |
| `crates/rdm-host` | `rdm-host`, a browser Native Messaging host. |
| `extension/` | A Chrome/Edge extension that hands browser downloads to `rdm-host`. |
| `crates/rdm-library` | The saved download list shared by `rdm`, the TUI and `rdm-host`. |
| `crates/rdm-testserver` | A scriptable mock server (library + binary) for tests and benchmarks. |

`rdm-server` and `rdm-proto` from the plan are not started yet.

## Documentation

The [`docs`](docs) folder has the user documentation:

- [Getting started](docs/getting-started.md): build, first download, pause
  and resume, troubleshooting.
- [Command reference](docs/commands.md): every option of `rdm`, `rdm-host`
  and `rdm-testserver`, plus exit codes.
- [Examples](docs/examples.md): ready-to-copy download commands.
- [User guide (PDF)](docs/rdm-user-guide.pdf): all of the above as a
  printable document.

## Use the CLI

```text
cargo build --release
target/release/rdm https://example.com/big.iso -o downloads
target/release/rdm https://example.com/big.iso -o "D:\My Games\big.iso"
target/release/rdm URL --sha256 <hex> -c 8 --limit 5M
```

`-o` (also `--output`, `--dir`, `--path`, `-d`) takes a folder, or a full file
path. A path counts as a file when it already exists as a file, or when it
doesn't exist yet and ends in an extension such as `.iso` or `.rar`. An
existing file is never overwritten; rdm saves `name (1).ext` next to it.
Folders are created as needed. To force a folder whose name contains a dot,
end it with `\`.

Press Ctrl-C to pause. Run the same command again to resume. If the link
expired meanwhile, run the command with a fresh link: when it serves the same
file (same name and size, matching `ETag` or `Last-Modified`), the download
continues where it stopped. Loopback and private-network addresses are refused
unless you pass `--allow-private`.

### Download manager

Run `rdm` with no link to open the download manager, a terminal UI built with
[ratatui](https://ratatui.rs) in the style of chat-based coding tools: a
scrolling activity log, a live panel of downloads, and a prompt. Paste a link
and press Enter to download it, or type `/` for commands (`/pause`,
`/resume`, `/link 3 <new link>` for an expired link, `/delete`, `/list`,
`/dir`, `/limit`, `/help`, ...). It lists every download, including ones
started from the command line, ones sent from the browser, and ones cut off
by a shutdown. Up to three run at once and the rest queue (`/max`); a link
you copy is offered in the prompt.

`rdm update` installs the latest release, checked against its SHA-256 sums.

Downloads are recorded in `%APPDATA%\rdm\downloads.json`. Each running
download holds a lock file, which the OS releases when the process ends, so a
download whose window was closed shows as paused rather than as "downloading".

## Use it from the browser

The extension catches downloads in Chrome, Edge, Brave, Chromium or Firefox and hands
them to the engine together with the page's cookies, so files behind a login
download too.

1. **Install the engine.** In the project folder, double-click
   `install.cmd` (or run `powershell -ExecutionPolicy Bypass -File
   .\install.ps1`). It builds rdm, copies `rdm.exe` and `rdm-host.exe` to
   `%LOCALAPPDATA%\rdm\bin`, adds that folder to your PATH (it adds to PATH,
   never replaces it) and registers the connector for Chrome, Edge, Brave and
   Chromium. No admin rights are needed. Rebuilding or moving the project
   folder no longer breaks the browser connection, because the browser runs
   the installed copy. Run the installer again after updating rdm.
2. **Load the extension.** Open `chrome://extensions` (or `edge://extensions`,
   `brave://extensions`), turn on **Developer mode**, click **Load unpacked**,
   and pick the `extension` folder (the installer opens it for you).
3. **Check.** A setup page opens on first install and turns green once the
   engine answers. The toolbar popup shows the engine version and download
   folder.
4. **Firefox** (optional). Open `about:debugging`, click **This Firefox**,
   then **Load Temporary Add-on**, and choose `manifest.json` in the folder
   the installer names (`target\extension-firefox` from the source code,
   `extension-firefox` in a release). Firefox only keeps an unsigned add-on
   until it closes, so load it again next time; that goes away once the
   add-on is published on addons.mozilla.org. For login cookies to reach rdm
   in Firefox, allow the add-on *Access your data for all websites* under
   its Permissions.

The extension ID is `pknafknpfgklbjopbclhcoadpjdkpngi`, fixed by the key in
the manifest; the connector only accepts that ID. To allow another, run
`rdm-host install --extension-id <ID>`. To remove everything,
`install.cmd -Uninstall` (downloads and settings are kept).

Using it:

- Downloads you start in the browser go to rdm. Untick *Take over browser
  downloads* in the popup to switch that off. If the engine isn't running,
  downloads stay in the browser.
- **Send a link with a speed:** click the rdm toolbar icon, paste a link,
  pick a speed (full speed, 10 MiB/s down to 100 KiB/s, or *Custom…* such as
  `750K` or `3M`) and press **Download**.
- **Right-click a link** and choose **Download with rdm**, then *Download
  (default speed)*, *At full speed*, or a limit.
- **Change the speed of a running download** with the speed list on its entry
  in the popup. It takes effect at once, without dropping any connection.
- **Default speed**, in the popup, applies to downloads taken over from the
  browser and to *Download (default speed)* in the right-click menu.
- **Choose where files go.** *Settings ▸ Download folder ▸ Change…* opens a
  Windows folder window and makes the chosen folder the default. In the send
  box, *Save to* picks a folder for one download; *Choose another folder…*
  adds one. rdm saves only into folders you picked this way, so a web page
  can never choose where a file lands.
- **See downloads in the rdm window.** *Open rdm* in the popup opens the
  download manager in a terminal; browser downloads show there as *in
  browser* and are announced as they arrive. Tick *Open the rdm window when
  a download starts* (under Settings) to open it each time you send one.

Settings live in `%APPDATA%\rdm\host.json` (`~/.config/rdm/host.json` on
Linux):

```json
{
  "downloadDir": "C:\\Users\\you\\Downloads",
  "connections": 8,
  "maxConnections": 16,
  "maxJobs": 3,
  "rateLimit": null,
  "allowPrivate": false,
  "folders": []
}
```

When the browser closes, running downloads pause and save their state.
**Resume** in the popup continues them later.

Safety rules for browser hand-offs (a web page can start a download):
- Only the extension ID in the manifest can start the host. The browser
  enforces this.
- Files are saved only to `downloadDir` or to a folder you picked in the
  Windows folder window (`folders`). A web page can't choose a folder. The
  extension can suggest a name, and the engine sanitizes it.
- `Cookie` and `Authorization` go only to the origin they were given for,
  never to a host a redirect points at. They are never written to disk.
- Loopback and LAN addresses stay blocked unless `allowPrivate` is set.
- Engine-controlled headers (`Range`, `Host`, `Proxy-*`, ...) can't be set,
  and a value containing CR/LF is rejected.

## Use the library

```rust
use rdm_core::{Config, Downloader, Event, Request};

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
4. **Save** `name.part.rdm` atomically (temp file + rename) every ~1 s or
   4 MiB, after `fsync` of the data it describes.
5. **Verify** size and optional SHA-256, rename `.part` to the final name,
   delete the state.

Reliability:
- Retries use backoff with jitter and honor `Retry-After`.
- A network outage is ridden out: connection failures are retried for 30
  minutes (`--retry-for`), not a fixed number of times, so a router restart
  doesn't end a long download. Server errors such as 503 still give up after
  8 tries in a row.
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
cargo test --workspace                       # about a minute
cd tests/extension && npm install && npm test # the extension popup, in jsdom
RDM_CRASH_ITERS=100 cargo test -p rdm-cli --test crash -- --nocapture
cargo test --release -p rdm-core --test perf -- --ignored --nocapture --test-threads=1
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
- A download that answers a submitted form (`POST`) stays with the
  browser: rdm can't repeat the form's data.
- In Firefox the extension loads as a temporary add-on, which Firefox
  removes when it closes, until it is published on addons.mozilla.org.
