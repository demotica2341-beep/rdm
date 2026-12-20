# Changelog

Notable changes to rdm. Versions follow [semantic versioning](https://semver.org).

## Unreleased

Nothing yet.

## 0.2.5 - 2026-12-20

### Added

- Automatic updates: `/update auto on` in the download manager makes rdm
  install a newer version by itself when its daily look finds one. Off
  unless turned on (`"autoUpdate"` in `prefs.json`).
- The browser connector (`rdm-host`) does the daily look too, so updates
  arrive for people who mostly use the browser.
- Updates replace the installed extension folders as well. Releases carry
  `rdm-extension.zip` and `rdm-extension-firefox.zip`, checked against
  `SHA256SUMS.txt` like the programs. An extension loaded with *Load
  unpacked* reloads itself with the new files once no download is running.

### Changed

- `/update` in the download manager installs the newer version instead of
  only reporting it.
- The update code moved into `rdm-library`, shared by `rdm` and `rdm-host`.

## 0.2.4 - 2026-12-08

### Fixed

- With a speed limit set, the speed shown jumped between the limit and
  several times it (up to 7.5 MiB/s for a 2 MiB/s limit with 8 connections).
  The limit itself held; the speed was worked out over a quarter second, in
  which connections sharing the limit deliver in bursts. It is now the
  average over the last 3 seconds, in the terminal, the download manager
  and the browser popup.
- In the download manager, browser downloads showed 0, their speed or
  double it in turn. Their speed now comes from the times their progress
  was saved, over a few seconds.

## 0.2.3 - 2026-12-07

### Added

- Scrollbars in the download manager: on the log, on the downloads panel
  (which now scrolls through every unfinished download instead of stopping
  at "and N more"), and on the command menu (which shows "3/18").
- The mouse wheel scrolls whatever is under the pointer; `Ctrl-â†‘`/`Ctrl-â†“`
  scroll the downloads panel. Hold Shift to select text with the mouse.
- README: features, install, quick start, project layout and roadmap.

### Fixed

- `/clear` and `Ctrl-L` no longer remove the rdm welcome header; they clear
  only the log.

## 0.2.2 - 2026-12-07

### Changed

- rdm's home is now <https://github.com/demotica2341-beep/rdm>. `rdm update`
  installs releases from there.

### Fixed

- A test of changing the speed limit while downloading measured from the
  wrong moment and failed on fast machines, which stopped the 0.2.1 release
  build.

## 0.2.1 - 2026-12-07

### Fixed

- **rdm now starts on a fresh Windows install.** The programs needed the
  Visual C++ runtime (`vcruntime140.dll`), which only PCs where another
  program installed it have; elsewhere they failed with "VCRUNTIME140.dll
  was not found". The runtime is now built in, and the release workflow
  checks that it stays that way.

### Changed

- The examples in the docs, the user guide and the tests use neutral file
  names.

## 0.2.0 - 2026-11-12

### Added

- **Download manager.** `rdm` with no link opens a terminal UI: an activity
  log, a live panel of downloads and a prompt with slash commands (`/pause`,
  `/resume`, `/link`, `/delete`, `/list`, `/dir`, `/limit`, ...).
- **Saved download list**, shared by the command line, the manager and the
  browser extension. Downloads cut off by closing the window or a shutdown
  show as paused and can be resumed.
- **Continue with a new link.** When a link expires, a fresh link to the
  same file continues the partial download instead of starting over.
- **Riding out network outages.** While the network is down, a download
  keeps retrying for 30 minutes (`--retry-for`) instead of failing after 8
  attempts.
- **Browser extension:** send a link with a chosen speed, a speed menu on
  right-click, a default speed, changing the speed of a running download,
  choosing the download folder in a system folder window, a folder per
  download, and **Open rdm** to see downloads in the manager.
- **Speed changes take effect at once.** The engine swaps a running
  download's limiter in place (`JobControl::set_rate_limit`), so nothing
  is paused or reconnected.
- **In the manager:** `/limit <#> <rate>` changes one download's speed
  while it runs; `/max` sets how many run at once, with a queue for the
  rest (3 by default); a link you copy is offered in the prompt and Tab
  takes it (`/clipboard off` stops rdm reading the clipboard).
- **Browser downloads in the manager** can be paused, resumed, slowed and
  deleted from there. Resuming goes to the browser first, which has the
  login cookies.
- **`rdm update`** installs the latest release after checking its SHA-256
  sums, and the manager says when a newer version exists.
- **Firefox.** `rdm-host install` registers with Firefox too, and the
  extension has a Firefox build (`manifest.firefox.json`), loaded as a
  temporary add-on for now.
- **Form downloads stay in the browser.** A download that answers a
  submitted form is no longer taken over, because rdm can't repeat the
  form's data and used to fetch the wrong file.
- **One-step install.** `install.cmd` builds rdm, installs it to
  `%LOCALAPPDATA%\rdm\bin`, adds it to PATH and connects the browser. A
  setup page in the extension shows whether the engine answers.
- `-o` accepts a folder or a full file path; paths with spaces work
  unquoted.
- User documentation in `docs/`, including a PDF guide generated by
  `docs/tools/make_guide.py`.

### Changed

- The project and its programs were renamed from `idm` to `rdm`.
- Progress is drawn on one line that updates in place.

### Fixed

- A speed limit is now exact from the first second. Before, each download
  and each speed change began with up to a second at full speed, and
  progress counted bytes before the limiter let them through.
- The extension popup no longer freezes after a speed is chosen.
- Sending the same link twice at once is refused; two jobs used to write the
  same partial file.
- PowerShell's handling of a quoted path ending in `\` no longer swallows
  the rest of the command line.

## 0.1.0

The first version: a segmented, resumable download engine with a command
line, crash-safe state, retries, work stealing, an adaptive connection
count, rate limits, SHA-256 checks, protection against requests to the local
network, and a browser extension with a Native Messaging host.
