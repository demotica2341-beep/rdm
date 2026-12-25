# Command reference

## rdm

```text
rdm [OPTIONS] <URL>...  download one link or several
rdm [OPTIONS] -i <FILE> download the links in a file
rdm [OPTIONS]           open the download manager
rdm update [--check]    update rdm to the latest release
rdm daemon [ACTION]     the background service
```

`<URL>` is the http or https address to download. Put it in quotes if it
contains `&`. Without a URL, rdm opens the download manager (see
[below](#the-download-manager)); the options then apply to downloads added in
it.

To continue a download whose link expired, run the same command with a fresh
link from the website. rdm continues from where it stopped when the new link
serves the same file.

### Where to save

| Option | Meaning | Default |
| --- | --- | --- |
| `-o <PATH>`, `--output-dir`, `--output`, `--dir`, `--path`, `-d` | A folder to save into, or a full file path. | `.` (current folder) |
| `-n <NAME>`, `--name` | File name to use instead of the server's. | server's name |

`-o` counts as a **file path** when the path is an existing file, or when it
doesn't exist yet and ends in an extension such as `.iso`, `.rar` or `.zip`.
Otherwise it's a **folder**. End a path with `\` to force a folder whose name
contains a dot (`-o "D:\v1.2\"`). With `-n`, `-o` is always a folder.

### Several links

| Option | Meaning | Default |
| --- | --- | --- |
| `<URL> <URL> ...` | Download all of them. | |
| `-i <FILE>`, `--input` | Also download the links in this file, one a line. Blank lines and lines starting with `#` are skipped; `-` reads standard input. | none |
| `-j <N>`, `--jobs` | How many download at once (`0`: all). | `/max`, or 3 |
| `-b`, `--background` | Hand the links to the [background service](#background-service) and return at once. | off |

With several links, `-o` is always a folder, and `--name` and `--sha256`
can't be used. Each finished file's path is printed on stdout. If some fail,
the rest still download and the exit code is `1`. Ctrl-C pauses all; the same
command goes on.

### Speed and connections

| Option | Meaning | Default |
| --- | --- | --- |
| `-c <N>`, `--connections` | Connections to start with. | 4 |
| `--max-connections <N>` | Most connections rdm may grow to. | 16 |
| `--limit <RATE>` | Speed limit: `500K`, `2M`, `1G` (per second, 1K = 1024 bytes). | none |
| `--no-adaptive` | Keep the connection count fixed. | off |
| `--no-steal` | Don't split remaining work between idle connections. | off |
| `--sequential` | Download front to back, so a video can play while downloading. | off |

At most 8 connections go to the same server at once, whatever `-c` says.

### Safety and checks

| Option | Meaning | Default |
| --- | --- | --- |
| `--sha256 <HEX>` | Expected SHA-256. The file is kept only if it matches. | none |
| `--max-size <BYTES>` | Refuse files larger than this. | none |
| `--allow-private` | Allow `localhost` and local-network addresses. | blocked |
| `--stall-timeout <SECS>` | Seconds without data before a connection is retried. | 30 |
| `--retry-for <MINUTES>` | How long to keep retrying while the network is down before giving up. Progress is kept either way. | 30 |

### Output

| Option | Meaning |
| --- | --- |
| `-q`, `--quiet` | No progress output. The saved path is still printed. |
| `-v`, `--verbose` | Log engine activity. Use `-vv` for more detail. |
| `-h`, `--help` | Show help. |
| `-V`, `--version` | Show the version. |

### Keys and exit codes

| | Meaning |
| --- | --- |
| **Ctrl-C** | Pause. Run the same command to resume. |
| exit `0` | Finished. The full path is printed on stdout. |
| exit `130` | Paused. |
| exit `1` | Failed. The reason is printed after `error:`. |

Progress and messages go to stderr; only the final path goes to stdout, so
`$path = rdm URL -q` captures it.

### The download manager

`rdm` with no URL, in a terminal, opens the download manager: a scrolling log,
a live panel of downloads, and a prompt. Paste a link and press Enter to
download it (optionally followed by a folder), or type a command:

| Command | Aliases | Does |
| --- | --- | --- |
| *link* `[folder]`, `/get <link> [folder]` | `/add`, `/download` | Download a link |
| `/list` | `/ls` | List all downloads |
| `/pause [#\|all]` | `/stop` | Pause a download |
| `/resume [#\|all]` | `/continue`, `/retry` | Resume a paused or failed download |
| `/link [#] <new link>` | `/relink` | Give a download a fresh link and continue it |
| `/delete <#>` | `/rm`, `/cancel` | Delete a download and its partial file (asks first; a finished file is kept) |
| `/forget <#>` | | Remove from the list, keep the files |
| `/prune` | | Remove finished downloads from the list |
| `/open [#]` | | Open the folder of a download |
| `/dir [folder]` | `/cd`, `/folder` | Show or set the folder for new downloads |
| `/limit [rate\|off]` | `/speed` | Show or set the speed limit for new downloads |
| `/limit <#> <rate\|off>` | `/speed` | Change the speed of one download now, even while it runs |
| `/max [n\|off]` | | Show or set how many downloads run at once (default 3). The rest wait in a queue |
| `/move <#> <place>` | | Reorder the queue: `top`, `bottom`, `up`, `down`, or a place such as `2` |
| `/schedule [rule\|off]` | | Show or set when downloads run (see [Schedule](#schedule)) |
| `/site [site] [setting]` | `/sites` | Show or change settings for one site (see [Settings for one site](#settings-for-one-site)) |
| `/service [on\|off]` | `/daemon` | Go on downloading with rdm closed (see [Background service](#background-service)) |
| `/service login on\|off` | | Start the service when you log in, or not (off by default) |
| `/notify [on\|off]` | `/notifications` | Desktop notifications when a download finishes, fails or its link expires (on by default) |
| `/clipboard [on\|off]` | | Offer download links you copy (on by default). `off` stops rdm reading the clipboard |
| `/update` | | Install a newer rdm now |
| `/update auto [on\|off]` | | Show, or turn on or off, installing updates by themselves |
| `/connections [n]` | `/conn` | Show or set connections for new downloads (1 to 64) |
| `/clear` | `/cls` | Clear the log (the rdm header stays) |
| `/help` | `/h`, `/?` | Show commands and keys |
| `/quit` | `/exit`, `/q` | Pause running downloads and exit. They go on the next time rdm opens |

Paste several links on lines of their own and rdm offers to download them
all. Several links on one line, separated by spaces, work too.

`#` is the download's number, shown in the panel and in `/list`; `3` and `#3`
both work. Without a number, a command acts on the only download it fits, or
lists the candidates. A unique prefix of a command works (`/pa` = `/pause`).

| Key | Does |
| --- | --- |
| `Enter` | Run the line; on the command menu, pick the highlighted command |
| `Tab` | Complete the highlighted command. On an empty line, take the copied link offered in the prompt |
| `↑` `↓` | Move in the command menu, or through earlier lines |
| `PgUp` `PgDn`, `Ctrl-Home` `Ctrl-End` | Scroll the log |
| `Ctrl-↑` `Ctrl-↓` | Scroll the downloads panel |
| Mouse wheel | Scroll the log, the downloads panel or the command menu under the pointer |
| `Shift`-drag | Select text (the mouse is used for scrolling) |
| `Esc` | Close the menu or clear the line |
| `Ctrl-U`, `Ctrl-W`, `Ctrl-A`, `Ctrl-E` | Clear the line, delete a word, go to start / end |
| `Ctrl-L` | Clear the log (the rdm header stays) |
| `Ctrl-C` | Clear the line; twice on an empty line quits (running downloads are paused and saved first; a third press quits at once) |
| `?` | Help, on an empty line |

Panel markers: spinner = downloading, `‖` paused, `!` link expired, `✗`
failed, `◆` running in another `rdm` window.

The folder, limit and connection count set with `/dir`, `/limit` and
`/connections`, plus `/max` and `/clipboard`, are saved in `%APPDATA%\rdm\prefs.json`. `-o`, `--limit` and
`-c` on the command line override them for that session.

### The queue

Downloads that can't start yet wait in a queue, which is saved with the
download list. Closing rdm keeps it: downloads that were running or waiting
go on the next time rdm opens, in the same order. A download you `/pause`
leaves the queue and stays paused.

### Background service

With the service on, downloads go on when every rdm window and the browser
are closed. Turn it on with `/service on` or:

| Command | Does |
| --- | --- |
| `rdm daemon`, `rdm daemon start` | Start the service. The manager and the browser use it from then on, and start it when needed. |
| `rdm daemon stop` | Pause its downloads, end it, and stop using it. |
| `rdm daemon status` | Say whether it runs, and how many downloads it has. |
| `rdm daemon autostart on\|off` | Start it when you log in. Off unless you turn it on. |
| `rdm daemon run` | Run it in this window, to see its messages. |

The manager works as before: the panel shows the service's downloads, and
`/pause`, `/limit`, `/link` and `/delete` reach them. `rdm <URL>` still
downloads in its own window; add `-b` to hand the link to the service.

- After a restart of the PC, the service goes on with its queue. Browser
  downloads that were running show as paused, because their login cookies are
  never saved: resume them from the browser.
- The service uses the network settings in [`host.json`](#rdm-host). A manager
  opened with `--allow-private` keeps its downloads to itself.
- After an update, the service restarts itself once it is idle.
- Its warnings are in `%APPDATA%\rdm\service.log`.

### Schedule

| Command | Does |
| --- | --- |
| `/schedule` | Show the rules, numbered |
| `/schedule run 23:00-07:00` | Download only at these times |
| `/schedule pause 09:00-17:00 weekdays` | Don't download at these times |
| `/schedule limit 1M 18:00-22:00 sat,sun` | At most 1 MiB/s, all downloads together |
| `/schedule remove 2`, `/schedule off` | Remove rule 2, or all |

Days are `mon` to `sun`, lists and ranges of them (`mon-fri`, `sat,sun`),
`weekdays` or `weekends`; without them a rule holds every day. A rule may run
past midnight and then belongs to the day it starts. With several `run`
rules, downloads run during any of them. Times are your PC's local time.

The schedule applies to the manager's and the browser's downloads while rdm
or the browser is open; with the background service on, always. `rdm <URL>`
in a terminal ignores it.

### Settings for one site

| Command | Does |
| --- | --- |
| `/site` | List them |
| `/site example.com connections 2` | At most 2 connections to the site, for all its downloads together |
| `/site example.com limit 2M` | Speed limit new downloads from it start with (each) |
| `/site example.com dir D:\Example` | Folder for new downloads from it |
| `/site example.com limit off`, `/site example.com off` | Remove one setting, or all |

They cover the site and everything under it (`files.example.com`), and apply
to the command line, the manager and the browser. The site is the one in the
link you give rdm, not one it redirects to. A folder, limit or speed you
choose for a download wins. They are kept in `%APPDATA%\rdm\sites.json`:

```json
{ "example.com": { "connections": 2, "limit": "2M", "dir": "D:\\Example" } }
```

### Downloads from the browser

Downloads sent from the browser extension appear in the manager as *in
browser*. `/pause`, `/resume`, `/limit <#> <rate>` and `/delete` work on them
too: the manager passes the request to the browser's `rdm-host`, and the
extension popup follows along. A paused browser download is resumed by the
browser when it is open, because only the browser has the login cookies
(they are never saved); otherwise it resumes in the manager.

### Updating

| Command | Does |
| --- | --- |
| `rdm update` | Download the latest release, check its signature (once releases are signed) and SHA-256 sums, and replace `rdm`, `rdm-host` and the installed extension folders. |
| `rdm update --check` | Only say whether a newer version exists. |

Once a day the download manager, or the browser connector (`rdm-host`)
when the browser starts it, looks for a newer version.

- **Automatic updates off** (the default): the manager says a newer version
  is available, and so does the popup of the browser extension; `/update` or
  the popup's **Install** button installs it.
- **Automatic updates on** (`/update auto on`, or `"autoUpdate": true` in
  `prefs.json`): the newer version is installed straight away. The programs
  that are running carry on with the old version until they are next
  started; downloads are not interrupted.

An update also replaces the extension folders the installer keeps
(`%LOCALAPPDATA%\rdm\extension` and `extension-firefox`). An extension
loaded from there with *Load unpacked* then reloads itself with the new
files, once no download is running, which also starts the new `rdm-host`.
A copy from a browser store updates through the store instead.

Set `"updates": false` in `prefs.json` to stop the daily look. An rdm built
from source (`target\release`) isn't replaced: update the source and run
`install.cmd`.

### Download list

Every download, from the command line or the manager, is recorded in
`%APPDATA%\rdm\downloads.json` (Linux: `~/.config/rdm/downloads.json`). Set
`RDM_HOME` to keep the list in another folder. The list holds full links,
which may contain access tokens; the manager shows them without the query
string. A download can run in only one `rdm` window at a time.

## install.cmd / install.ps1

The one-step setup, in the project folder. Double-click `install.cmd`, or run
`powershell -ExecutionPolicy Bypass -File .\install.ps1` with these options:

| Command | Meaning |
| --- | --- |
| `install.cmd` | Build rdm, copy `rdm.exe` and `rdm-host.exe` to `%LOCALAPPDATA%\rdm\bin`, add that folder to PATH, register the browser connector, and open the `extension` folder for *Load unpacked*. |
| `install.ps1 -NoBuild` | The same, using the programs already in `target\release`. |
| `install.cmd -Uninstall` | Unregister the connector, delete `%LOCALAPPDATA%\rdm\bin` and take it off PATH. Downloads, the download list and settings are kept. |

The installer only *adds* its folder to your user PATH, or removes that one
entry; it never rewrites the rest. If the browser is using `rdm-host.exe`
while you reinstall, the old copy is moved aside and the browser picks up the
new one the next time it starts it. Without Rust, it tells you to install it
from <https://rustup.rs>.

## Browser extension

| Where | What |
| --- | --- |
| Toolbar popup, top | Paste a link, pick a speed (full speed, 10 MiB/s … 100 KiB/s, or *Custom…* like `750K`, `1.5M`), press **Download**. |
| Toolbar popup, *Default speed* | Speed for downloads taken over from the browser and for *Download (default speed)* in the right-click menu. |
| Toolbar popup, each download | Pause, resume, cancel, and a speed list that changes the speed while it runs. It takes effect at once. |
| Toolbar popup, *Save to* | Folder for this download: the download folder, a folder picked before, or *Choose another folder…* (opens a Windows folder window). |
| Settings ▸ *Download folder ▸ Change…* | Makes a folder you pick in the folder window the default for browser downloads. |
| Settings ▸ *Open the rdm window when a download starts* | Opens the download manager in a terminal each time you send a download. |
| Toolbar popup, *rdm … is available* | Shown when there is a newer rdm. **Install** updates rdm. |
| Toolbar popup, **Open rdm** | Opens the download manager now (unless one is open). Browser downloads show there as *in browser*. |
| Right-click a link | **Download with rdm** ▸ *Download (default speed)*, *At full speed*, *Limit to …*. |
| `setup.html` | Opens on first install; shows whether the engine answers and how to install it. Also linked as **Setup** in the popup. |

Speeds are binary units, like the command line: 1 MiB/s = 1024 KiB/s. A
download's own limit and the host's `rateLimit` both apply; the lower wins.

## rdm-host

The browser starts `rdm-host` itself. You only run it to register it.
`install.cmd` does this for you.

| Command | Meaning |
| --- | --- |
| `rdm-host install` | Register for Chrome, Edge, Chromium, Brave and Firefox (current user, no admin needed). Run again after moving the `.exe`. |
| `rdm-host install --extension-id <ID>` | Allow a different extension ID. Repeat the option to allow several. |
| `rdm-host uninstall` | Remove the registration. |
| `rdm-host --help` | Show help and the settings file location. |
| `rdm-host --version` | Show the version. |

Settings file: `%APPDATA%\rdm\host.json` (Linux: `~/.config/rdm/host.json`).
Set `RDM_HOST_CONFIG` to use a different file.

| Setting | Meaning | Default |
| --- | --- | --- |
| `downloadDir` | Where browser downloads are saved. | your Downloads folder |
| `connections` | Connections per download to start with. | 8 |
| `maxConnections` | Most connections per download. | 16 |
| `maxJobs` | Downloads running at once; the rest wait in a queue. | 3 |
| `rateLimit` | Speed limit in bytes per second, or `null`. | `null` |
| `allowPrivate` | Allow local-network addresses. | `false` |
| `folders` | Other folders you picked in the folder window (most recent first, up to 8). Downloads may go only to `downloadDir` or these. | `[]` |

Set the environment variable `RDM_LOG=debug` to get host logs on stderr
(Chrome shows them when started with `--enable-logging`).

## rdm-testserver

A local server for trying rdm without the internet.

```text
rdm-testserver [--port N] [--size 1G] [--throttle 5M] [--uneven 8M,512K] [--no-ranges]
```

| Option | Meaning |
| --- | --- |
| `--port <N>` | Port to listen on. |
| `--size <SIZE>` | Size of the test file. |
| `--throttle <RATE>` | Speed limit per connection. |
| `--uneven <R1,R2,...>` | A different speed for each connection, in turn. |
| `--no-ranges` | Act like a server that doesn't support ranges. |

It prints the file URL and its SHA-256. Downloading from it needs
`--allow-private`, because it runs on your own PC.

## Developer commands

| Command | Meaning |
| --- | --- |
| `cargo build --release` | Build everything. |
| `cargo test --workspace` | Run all tests (about 60 s). |
| `cargo clippy --workspace --all-targets -- -D warnings` | Lint. |
| `cargo fmt --all` | Format the code. |
| `python scripts/service_check.py` | Check link files, the queue and the background service with the real programs. |
| `$env:RDM_CRASH_ITERS=100; cargo test -p rdm-cli --test crash -- --nocapture` | Kill and resume a download 100 times. |
| `cargo test --release -p rdm-core --test perf -- --ignored --nocapture --test-threads=1` | Speed benchmarks. |
