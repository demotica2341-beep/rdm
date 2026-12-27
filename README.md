<div align="center">

# rdm

**A fast, resumable download manager for the terminal and the browser, written in Rust.**

[![CI](https://github.com/demotica2341-beep/rdm/actions/workflows/ci.yml/badge.svg)](https://github.com/demotica2341-beep/rdm/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/demotica2341-beep/rdm)](https://github.com/demotica2341-beep/rdm/releases/latest)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)
![Platforms](https://img.shields.io/badge/platform-Windows%20%7C%20Linux-lightgrey)
![Rust](https://img.shields.io/badge/rust-stable%20%C2%B7%20edition%202024-orange)

[Download](https://github.com/demotica2341-beep/rdm/releases/latest) ·
[Getting started](docs/getting-started.md) ·
[Commands](docs/commands.md) ·
[User guide (PDF)](docs/rdm-user-guide.pdf) ·
[Roadmap](#roadmap) ·
[Contributing](CONTRIBUTING.md) ·
[Changelog](CHANGELOG.md)

</div>

rdm splits each file into parts and fetches them over several connections at
once, so big downloads finish faster. If anything interrupts it (you pause, the
Wi-Fi drops, the PC shuts down, the link expires), it continues from where it
stopped instead of starting over. It comes with a command line, a full-screen
terminal download manager, and a browser extension that hands your browser's
downloads to it.

```text
╭────────────────────────────────────────────────────────╮
│ ✻ Welcome to rdm  v0.3.2                               │
│                                                        │
│ Paste a link and press Enter to download it.           │
│ Type / for commands, /help for keys.                   │
│                                                        │
│ saving to D:\Downloads                                 │
╰────────────────────────────────────────────────────────╯

> https://cdimage.debian.org/debian-cd/current/amd64/iso-dvd/debian-13.1.0-amd64-DVD-1.iso
● #3 Downloading debian-13.1.0-amd64-DVD-1.iso (3.7 GiB)
  ⎿  into D:\Downloads

> /limit 1 2M
✓ #1 ubuntu-24.04.3-desktop-amd64.iso: 2.0 MiB/s

 Downloads · 2 active · ↓ 14.6 MiB/s ───────────────────────────────────────────────────────────
⠹ #1    ubuntu-24.04.3-desktop-amd64.iso   ███████░░░░░  62.0%  3.7 / 5.9 GiB        2.0 MiB/s  18m   downloading
⠹ #3    debian-13.1.0-amd64-DVD-1.iso      █░░░░░░░░░░░   8.0%  301 MiB / 3.7 GiB   12.6 MiB/s  4m35s downloading
‖ #2    photos-2026.zip                    █████░░░░░░░  41.0%  820 MiB / 2.0 GiB                     paused
╭──────────────────────────────────────────────────────────────────────────────────────────────╮
│> Paste a link to download, or type / for commands                                            │
╰──────────────────────────────────────────────────────────────────────────────────────────────╯
 ? for shortcuts · / for commands                              D:\Downloads · 8 conn · no limit 
```

## Contents

- [Features](#features)
- [Install](#install)
- [Quick start](#quick-start)
- [Documentation](#documentation)
- [How it works](#how-it-works)
- [Project layout](#project-layout)
- [Roadmap](#roadmap)
- [Known limitations](#known-limitations)
- [Contributing](#contributing)
- [Security](#security)
- [License](#license)
- [Acknowledgements](#acknowledgements)

## Features

**Fast**
- Several connections per file (4 to start, up to 16), adjusted to what the
  server and your line can take.
- Idle connections take over part of the slowest connection's work, and a
  connection far below the others' speed is replaced.

**Never starts over**
- Pause with Ctrl-C and resume later, even after a reboot.
- Progress is saved safely every second, so a crash or power cut loses at
  most a second of work.
- Rides out network outages: it keeps retrying for 30 minutes while the
  connection is down and carries on when it comes back.
- When a link expires, a fresh link to the same file continues the download.
- A file that changed on the server is never mixed with the old partial
  download.

**In control**
- Speed limits per download or for everything, changeable while a download
  runs.
- A queue that survives closing rdm: up to three downloads run at once, the
  rest wait their turn, and `/move` reorders them.
- Many links at once: several on the command line, a text file, or pasted
  together.
- A schedule: download only at night, pause during work, or slow down at set
  times.
- Settings for single sites: a connection cap, speed limit and folder.
- SHA-256 checks, size limits, and front-to-back mode for watching a video
  while it downloads.

**Works unattended**
- An optional background service goes on downloading with every window and the
  browser closed, and can start when you log in.
- Desktop notifications when a download finishes, fails or needs a new link.

**A terminal download manager**
- Run `rdm` with no link: an activity log, a live downloads panel and a
  prompt, built with [ratatui](https://ratatui.rs).
- Paste a link to download it; `/` opens a menu of commands (`/pause`,
  `/resume`, `/limit`, `/link`, `/delete`, ...).
- Copied download links are offered in the prompt; scrollbars and the mouse
  wheel move through long lists.

**Browser integration**
- An extension for Chrome, Edge, Brave and Firefox sends downloads to rdm with
  your login cookies, so files behind a login work too.
- Pick a speed and folder per download, change speeds live, and see browser
  downloads in the terminal manager.

**Safe by default**
- Local-network addresses are blocked unless you allow them, checked on the
  address actually connected to.
- Server-supplied file names can't escape the download folder, and a web page
  can't choose where a file lands.
- Cookies are sent only to the site they belong to and never written to disk.

**Easy to keep up to date**
- One-step install on Windows with no admin rights and no Rust needed.
- `rdm update` installs the latest release after checking its SHA-256 sums,
  and `/update auto on` makes updates install by themselves, extension
  included.

## Install

### Windows (recommended)

1. Download `rdm-<version>-windows-x64.zip` from the
   [latest release](https://github.com/demotica2341-beep/rdm/releases/latest).
2. Extract it and double-click **`install.cmd`**.

   It copies rdm to `%LOCALAPPDATA%\rdm\bin`, adds that folder to your PATH and
   connects your browsers. No admin rights, Rust or Visual C++ runtime needed.
   The programs aren't code-signed yet, so Windows may ask you to confirm
   (**More info → Run anyway**).
3. Open a new terminal and run `rdm`.

For the browser extension, see [Use it from the browser](#use-it-from-the-browser).
To remove rdm later: `install.cmd -Uninstall` (downloads and settings are kept).

### With npm (Windows and Linux)

```sh
npm install -g rdm-cli
rdm-host install          # connects your browsers; prints the extension's folder
```

Update it with `npm install -g rdm-cli@latest`. On Linux it needs glibc 2.39
or newer (Ubuntu 24.04, Debian 13, Fedora 40). See
[npm/rdm-cli/README.md](npm/rdm-cli/README.md) for updating and removing.

### From source

Needs the latest stable [Rust](https://rustup.rs).

```powershell
git clone https://github.com/demotica2341-beep/rdm.git
cd rdm
.\install.cmd            # Windows: builds, then installs as above
```

```bash
cargo build --release    # any platform; programs land in target/release
```

### Linux

Download `rdm-<version>-linux-x64.tar.gz` from the latest release, put `rdm`
and `rdm-host` on your PATH, and run `rdm-host install` to connect Chrome,
Chromium, Edge, Brave and Firefox.

## Quick start

### Command line

```powershell
rdm https://example.com/big.iso                    # into the current folder
rdm https://example.com/big.iso -o D:\Downloads    # into a folder
rdm https://example.com/big.iso --limit 2M -c 8    # 2 MiB/s, 8 connections
rdm -i links.txt -o D:\Downloads                   # every link in a file
```

Press **Ctrl-C** to pause; run the same command again to resume. If the link
has expired by then, run it with a fresh link from the website.

### Download manager

```powershell
rdm
```

Paste a link and press Enter. Type `/` for commands or `/help` for keys:

| Command | Does |
| --- | --- |
| *a link* | Download it |
| `/pause [#\|all]`, `/resume [#\|all]` | Pause or resume |
| `/limit 3 2M` | Change download #3's speed now |
| `/link 3 <new link>` | Continue #3 with a fresh link |
| `/max 2`, `/move 5 top` | Run two at a time; put #5 first in the queue |
| `/service on` | Go on downloading with rdm and the browser closed |
| `/schedule run 23:00-07:00` | Download only at night |
| `/site example.com connections 2` | Settings for one site |
| `/list`, `/delete 3`, `/dir` | List, delete, set the folder |
| `/update`, `/update auto on` | Update rdm now, or let it update itself |

### Use it from the browser

1. Install rdm as above. It registers itself with your browsers.
2. Open `chrome://extensions` (or `edge://extensions`), turn on **Developer
   mode**, click **Load unpacked**, and choose `%LOCALAPPDATA%\rdm\extension`.
3. A setup page opens and turns green when rdm answers.

Downloads you start in the browser now go to rdm. Click the rdm toolbar icon to
send a link with a chosen speed and folder, or right-click a link and choose
**Download with rdm**. Firefox, settings and the safety rules are covered in
[Getting started](docs/getting-started.md#8-download-from-the-browser-optional).

### As a Rust library

```rust
use rdm_core::{Config, Downloader, Event, Request};

let dl = Downloader::new(Config::default())?;
let mut job = dl.start(Request::new(url, "downloads").sha256(hex));
while let Some(ev) = job.events().recv().await {
    if let Event::Progress(p) = ev { /* draw progress */ }
}
let path = job.wait().await?;
```

`job.control()` can `pause()`, `cancel()` or `set_rate_limit()` while it runs.

## Documentation

| | |
| --- | --- |
| [Getting started](docs/getting-started.md) | Install, first download, pause and resume, the download manager, the browser, troubleshooting |
| [Command reference](docs/commands.md) | Every option of `rdm`, `rdm-host` and `rdm-testserver`, keys, settings and exit codes |
| [Examples](docs/examples.md) | Ready-to-copy commands |
| [User guide (PDF)](docs/rdm-user-guide.pdf) | All of the above as a printable document |
| [Engine design](docs/engine-design.md) | The original plan of the download engine |
| [Benchmarks](bench/RESULTS.md) | Speed, CPU and memory next to curl |
| [Changelog](CHANGELOG.md) | What changed in each release |

## How it works

1. **Probe** the server with `Range: bytes=0-0`. Ranges count as supported only
   on a valid `206` with `Content-Range`.
2. **Plan** segments and **pre-allocate** `name.part`. Each connection writes
   only its own byte range straight into that file, so there is no merge step.
3. **Save** progress to `name.part.rdm` atomically about once a second, after
   the data it describes is on disk.
4. **Verify** the size (and SHA-256 if given), then rename `.part` to the final
   name.

`If-Range` on every request detects a file that changed on the server.
Network-level failures are retried for a set time; server errors such as 503
are retried a set number of times and honour `Retry-After`. The network policy
is checked against the resolved address inside the HTTP client, so DNS
rebinding can't reach your local network, and every redirect is checked again.

## Project layout

| Path | What it is |
| --- | --- |
| [`crates/rdm-core`](crates/rdm-core) | The download engine: a library with no UI |
| [`crates/rdm-cli`](crates/rdm-cli) | The `rdm` command and the terminal download manager |
| [`crates/rdm-host`](crates/rdm-host) | `rdm-host`, the program browsers start to hand downloads to rdm |
| [`crates/rdm-library`](crates/rdm-library) | The download list shared by the three above |
| [`crates/rdm-sign`](crates/rdm-sign) | Signs releases. For whoever publishes rdm |
| [`crates/rdm-testserver`](crates/rdm-testserver) | A mock server whose misbehaviour tests can script |
| [`extension/`](extension) | The browser extension (plain JavaScript, no build step) |
| [`docs/`](docs) | User documentation and the PDF guide's generator |
| [`tests/extension`](tests/extension), [`scripts/`](scripts) | Extension tests and end-to-end checks |

## Roadmap

rdm is young. These are planned, roughly in order; ideas and pull requests are
welcome.

**Getting it to everyone**
- [ ] Publish the extension on the Chrome Web Store, Edge Add-ons and
      addons.mozilla.org, so no Developer mode is needed and Firefox keeps it.
- [ ] Code-sign the Windows programs, so Windows doesn't warn before running
      them.
- [ ] Turn on release signing (built, waiting for the project's key), so
      `rdm update` can prove a download came from this project.
- [ ] Packages for `winget` and Scoop.
- [ ] A Linux installer and desktop testing; macOS builds.

**Features**
- [ ] Upload finished downloads straight to Google Drive.
- [ ] Mirrors: fetch one file from several servers at once.
- [ ] Video streams (HLS `.m3u8`): download every piece into one file.
- [ ] Site plugins that turn a file-hosting page into a direct link.
- [ ] Remote control of your downloads from your phone or another computer.
- [ ] Light theme and more layout options in the terminal manager.

## Known limitations

- A server that doesn't identify file versions (no `ETag` or
  `Last-Modified`) can't be resumed safely, so that download starts over.
- If such a server also changes the file during a download without changing
  its size, rdm can't notice. Pass `--sha256` when the site publishes one.
- A server without range support gets one connection, which restarts from
  zero if interrupted.
- Browser downloads interrupted by restarting the PC wait for you to resume
  them in the browser: rdm never saves the login cookies they need.
- A download that answers a submitted form (`POST`) stays with the browser.
- In Firefox the extension is a temporary add-on until it is published.
- CI runs on Windows and Linux; macOS isn't tested.

## Contributing

Contributions are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) explains how to
build, which checks to run, and what a good change looks like. Found a bug or
have an idea? [Open an issue](https://github.com/demotica2341-beep/rdm/issues/new/choose).
Everyone taking part follows the [code of conduct](CODE_OF_CONDUCT.md). In short:

```text
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Security

Please report vulnerabilities privately, as described in
[SECURITY.md](SECURITY.md), which also lists what rdm defends against.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option. Unless you say otherwise, any contribution you submit is
licensed the same way, without extra terms.

## Acknowledgements

rdm was built with [Claude Code](https://claude.com/claude-code), Anthropic's
agentic coding tool, working alongside the maintainer. Commits made that way
carry a `Co-Authored-By: Claude` line.

It stands on [Tokio](https://tokio.rs), [reqwest](https://github.com/seanmonstar/reqwest),
[ratatui](https://ratatui.rs), [crossterm](https://github.com/crossterm-rs/crossterm)
and [governor](https://github.com/boinkor-net/governor), among others.
