# Changelog

Notable changes to rdm. Versions follow [semantic versioning](https://semver.org).

## Unreleased

Nothing yet.

## 0.3.2 - 2026-12-27

### Added

- An npm package, `rdm-cli`, for Windows and Linux (x64), with the programs
  and both browser extensions.

### Changed

- `rdm update` and automatic updates leave a copy that npm installed alone,
  and say how to update it with npm.

## 0.3.1 - 2026-12-25

### Fixed

- A file that changed on the server during a download could be saved as a
  mix of the old and new versions, if the server ignores `If-Range` or has
  only a weak `ETag`. rdm now compares the version of every part it gets and
  starts over when it differs.
- The download list was emptied if another program, such as a virus scanner,
  had it open at the wrong moment. Settings could be lost the same way, and a
  partial download could start over. rdm now waits a moment, and never saves
  over a file it couldn't read.
- Settings are flushed to the disk, so a power cut can't leave them empty.
- A download the background service can't start, for example because its
  drive is missing, is marked failed with the reason instead of quietly
  paused.
- The manager said twice at the start that it goes on with earlier downloads.

### Changed

- Closing the window with its X, logging off or shutting down now saves
  running downloads the way `/quit` does. Before, up to a second of progress
  was fetched again.
- The background service writes its warnings to `service.log` in the
  settings folder.

## 0.3.0 - 2026-12-22

### Added

- **Background service.** `/service on` or `rdm daemon` keeps downloads going
  with every rdm window and the browser closed. It can start at login
  (`/service login on`, off by default) and goes on with its queue after a
  crash or restart. `rdm -b <URL>...` hands links to it. The browser's
  messages reach it over a pipe only your user can write to, so login cookies
  still never touch the disk.
- **Schedule.** `/schedule run 23:00-07:00`, `/schedule pause 09:00-17:00
  weekdays` and `/schedule limit 1M 18:00-22:00` set when downloads run and
  how fast.
- **Several links at once.** `rdm URL URL...`, `rdm -i links.txt` (with `-j`
  for how many at a time), and pasting many lines into the manager.
- **Settings for one site**, by domain, in `sites.json` or with `/site`: a
  connection cap shared by all downloads from it, a speed limit and a folder.
- **Desktop notifications** when a download finishes, fails or its link
  expires. `/notify off` turns them off.
- `/move` reorders the queue.
- The browser popup says when a newer rdm is available and can install it.
- Release signing: `rdm update` can check that a release is signed with the
  project's own key, for a version newer than the installed one. It takes
  effect once the project publishes its key.

### Changed

- The queue is saved. Downloads that were running or waiting when rdm was
  closed go on when it opens again; before, the queue was forgotten and
  running ones stayed paused. Ones you paused stay paused.
- Pausing or deleting a download with a low speed limit takes effect at once
  instead of after the limit lets the next piece through.

### Fixed

- The manager no longer overwrites settings another rdm program changed
  while it was open.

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
