# Getting started

## 1. Build

You need Rust (install it from <https://rustup.rs>). In the project folder:

```powershell
cargo build --release
```

This builds three programs in `target\release`:

| Program | What it does |
| --- | --- |
| `rdm.exe` | Downloads a URL from the command line. |
| `rdm-host.exe` | Lets the browser extension send downloads to rdm. |
| `rdm-testserver.exe` | A local test server, for trying rdm without the internet. |

To run `rdm` from any folder, add `target\release` to your `PATH`, or copy
`rdm.exe` to a folder that is already on it. The examples below write plain
`rdm`.

## 2. Download a file

```powershell
rdm https://example.com/file.zip
```

The file is saved in the current folder under the name the server gives it.
While it runs you see a single progress line that updates in place:

```text
Downloading file.zip (1.4 GiB)
 42.0%  602.3 MiB / 1.4 GiB  18.2 MiB/s  8 conn  ETA 46s
```

When it finishes, rdm prints the full path of the saved file.

**Several files:** give several links, or put them in a text file, one a line:

```powershell
rdm https://example.com/a.zip https://example.com/b.zip
rdm -i links.txt -o D:\Downloads
```

Three download at a time; `-j 5` makes it five.

## 3. Choose where it goes

```powershell
rdm https://example.com/file.zip -o D:\Downloads
rdm https://example.com/file.zip -o "D:\My Games\file.zip"
```

- `-o` takes a folder or a full file path. Missing folders are created.
- Put a path containing spaces in quotes. (Unquoted works too, but quotes are
  safer.)
- An existing file is never overwritten; rdm saves `file (1).zip` instead.

## 4. Pause and resume

Press **Ctrl-C** to pause. rdm saves its progress and exits.

To resume, run **the same command again**. rdm finds the `.part` file and
continues where it stopped, even after a reboot.

**If the link has expired** (many download sites issue links that stop
working after a few hours), the old command fails with `the link has expired
or access was denied`. Your progress is kept. Get a new link from the website
and run the command with the new link instead:

```powershell
rdm "https://site.example/new-link..." -o "E:\New folder"
```

As long as the new link serves the same file (same name and size, and the
server reports the same version), rdm continues from where it stopped. If the
server now names the file differently, add `-n` with the old name.

While a download is in progress you will see two files next to it:

| File | Meaning |
| --- | --- |
| `file.zip.part` | The download itself, filled in as it goes. |
| `file.zip.part.rdm` | A small record of which bytes are done. |

When the download completes, `.part` is renamed to `file.zip` and the
`.part.rdm` file is deleted. Don't delete them while a download is paused,
or it will have to start over.

## 5. The download manager

Run `rdm` on its own, without a link, to open the download manager. It works
like a chat: you type at the prompt at the bottom, and what happens scrolls by
above it. The downloads in progress sit in a live panel just above the prompt.

```text
╭────────────────────────────────────────────────╮
│ ✻ Welcome to rdm  v0.3.1                       │
│                                                │
│ Paste a link and press Enter to download it.   │
│ Type / for commands, /help for keys.           │
│                                                │
│ saving to E:\New folder                        │
╰────────────────────────────────────────────────╯

> https://site.example/d/big.iso?token=...
● #2 Connecting to site.example

● #2 Downloading big.iso (4.0 GiB)
  ⎿  into E:\New folder

> /resume 1
✗ #1 debian-13-dvd-1.iso: the link has expired or access was denied (HTTP 403)
  ⎿  The link has probably expired. Your progress is kept.
     Get a new link from the website, then: /link 1 <new link>

 Downloads · 1 active · ↓ 6.1 MiB/s ────────────────────────────────────────────────────
‖ #1   debian-13-dvd-1.iso  █████████░░░  78.4%  19.9 / 23.6 GiB              link expired
⠹ #2   big.iso              ███░░░░░░░░░  21.0%  860 MiB / 4.0 GiB  6.1 MiB/s  downloading
╭──────────────────────────────────────────────────────────────────────────────────────╮
│> Paste a link to download, or type / for commands                                    │
╰──────────────────────────────────────────────────────────────────────────────────────╯
 ? for shortcuts · / for commands                     E:\New folder · 8 conn · no limit 
```

**To download something, paste its link and press Enter.** It goes into the
folder shown at the bottom right. To use another folder for one download, put
the folder after the link: `https://site.example/file.zip D:\Games`.

Everything else is a command that starts with `/`. Type `/` and a menu of
commands appears; keep typing to narrow it down, use `↑` `↓` to choose, and
`Tab` to fill it in.

Every download has a number (`#1`, `#2`, …). Commands take that number, or act
on the obvious download when you leave it out: `/pause` with one download
running pauses that one.

| Command | Does |
| --- | --- |
| *a link* `[folder]` | Download it. `/get` does the same |
| `/list` | List all downloads, finished ones included |
| `/pause [#\|all]` | Pause a download |
| `/resume [#\|all]` | Resume a paused or failed download |
| `/link [#] <new link>` | Give a download a fresh link and continue it (for expired links) |
| `/delete <#>` | Delete a download and its partial file. Asks first. A finished file is kept |
| `/forget <#>` | Remove a download from the list, keeping its files |
| `/prune` | Remove finished downloads from the list |
| `/open [#]` | Open the download's folder in Explorer |
| `/dir [folder]` | Show or set the folder for new downloads |
| `/limit [rate\|off]` | Show or set the speed limit for new downloads, e.g. `2M` |
| `/limit <#> <rate\|off>` | Change the speed of one download right now, e.g. `/limit 3 2M` |
| `/max [n\|off]` | How many downloads run at once (3 unless you change it). The rest wait their turn |
| `/move <#> <place>` | Reorder the queue: `top`, `bottom`, `up`, `down` or a number |
| `/service [on\|off]` | Go on downloading with rdm and the browser closed |
| `/schedule [rule\|off]` | When downloads run, e.g. `/schedule run 23:00-07:00` |
| `/site [site] [setting]` | Settings for one site, e.g. `/site example.com connections 2` |
| `/notify [on\|off]` | Desktop notifications when a download ends |
| `/clipboard [on\|off]` | Offer links you copy. `off` stops rdm looking at the clipboard |
| `/update` | Install a newer rdm now |
| `/update auto on` | Install updates by themselves (off unless you turn it on) |
| `/connections [n]` | Show or set connections for new downloads |
| `/clear` | Clear the log (the rdm header stays) |
| `/help` | Show the commands and keys |
| `/quit` | Pause running downloads and exit. They go on the next time |

Short forms work too: `/pa 1` is `/pause 1`, and `/rm`, `/ls`, `/retry`,
`/exit` are aliases.

| Key | Does |
| --- | --- |
| `Enter` | Run the line |
| `Tab` | Complete a command from the menu, or take the copied link offered in the prompt |
| `↑` `↓` | Choose from the menu, or go back through earlier lines |
| `PgUp` `PgDn` | Scroll the log. `Ctrl-End` jumps back to the bottom |
| `Ctrl-↑` `Ctrl-↓` | Scroll the downloads panel when it lists more than six |
| Mouse wheel | Scroll whatever is under the pointer: log, downloads or command menu |
| `Shift`-drag | Select text to copy (the mouse is used for scrolling) |
| `Esc` | Close the menu, or clear the line |
| `Ctrl-U` / `Ctrl-W` | Clear the line / delete the last word |
| `Ctrl-L` | Clear the log (the rdm header stays) |
| `Ctrl-C` | Clear the line. Press it twice on an empty line to quit |
| `?` | Show help (on an empty line) |

The panel's markers: a spinner means downloading here, `‖` paused, `!` link
expired, `✗` failed, `◆` running in another `rdm` window. Downloads that were
running or waiting when you closed rdm or shut down the PC go on when you
open it again. Ones you paused stay paused.

**Keep downloading with everything closed.** Type `/service on`. From then on
a small background program does the downloading, for the manager and the
browser, and closing them changes nothing. `/service login on` also starts it
when you log in, so an unfinished queue goes on after a restart by itself.

**Download at night.** `/schedule run 23:00-07:00` downloads only between
those times; `/schedule limit 1M 09:00-17:00 weekdays` goes easy on the
connection during work. `/schedule off` removes it. Both work best with the
service on.

**A site that blocks many connections?** `/site example.com connections 2`
keeps rdm to two for that site. See [commands.md](commands.md#settings-for-one-site)
for its other settings.

**A link expired?** The log says so and shows the command to use. Get a new
link from the website and type `/link 1 <new link>` (or just `/link <new
link>` if only one download needs it). It continues from where it stopped.

To paste, right-click or press Ctrl-V (Ctrl-Shift-V in some terminals). The
folder, speed limit and connection count you set are remembered for next
time. Options on the command line win for that session: `rdm -o D:\Games
--limit 2M`.

The download list is saved in `%APPDATA%\rdm\downloads.json`. It holds the
full links, which can include access tokens, so it sits in your private
settings folder. Links are shown on screen without their tokens.

## 6. How it downloads

rdm splits the file into parts and fetches them over several connections at
once (4 to start, more if it helps, up to 16). Each connection writes straight
into its own section of the one `.part` file, so there is no merge step and
nothing is zipped or unzipped. You get exactly the file the server sends: a
`.rar` stays a `.rar`.

If a connection stalls or drops, only its part is retried. If a connection
is much slower than the others, it is replaced.

## 7. Check the file

If the website publishes a SHA-256 hash, pass it:

```powershell
rdm https://example.com/file.iso --sha256 3f2a...e91c
```

rdm keeps the file only if the hash matches.

## 8. Download from the browser (optional)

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

Settings are in `%APPDATA%\rdm\host.json`. See
[commands.md](commands.md#rdm-host) for details. To remove everything, run
`install.cmd -Uninstall`.

## Troubleshooting

| You see | What to do |
| --- | --- |
| `error: unexpected argument ...` | A path with spaces was split. Put it in quotes: `-o "E:\New folder"`. |
| `blocked by network policy: ...` | The URL points to your own PC or local network. Add `--allow-private` if you mean it. |
| `retry 3 in 2.1s: ...` | A connection dropped and is being retried. No action needed. |
| `waiting to retry (try 12, next in 45s): ...` | The network is down or the server stopped answering. rdm keeps trying for 30 minutes (`--retry-for` changes that) and carries on by itself when it comes back. |
| The download stopped with an error | Run the same command again. It resumes. |
| `the link has expired or access was denied` | Get a new link from the website and run the command with it, or type `/link <#> <new link>` in the manager. Progress is kept. |
| `already running in another rdm window` | That download is running elsewhere. Pause it there, or use that window. |
| It starts from 0% on resume | The server gives no way to tell whether the file changed (no `ETag` or `Last-Modified`), so rdm can't safely resume it. |
| A download waits "for the schedule" | A `/schedule` rule says not to download now. `/schedule` shows it, `/schedule off` removes it. |
| No notifications | Check `/notify`, and *Settings ▸ System ▸ Notifications* in Windows (rdm has its own entry there after the first one). |
| Slow speed | Check that you didn't pass `--limit`. Try `-c 8`. Some servers cap each connection. |
