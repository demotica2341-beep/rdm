# Getting started

## 1. Build

You need Rust (install it from <https://rustup.rs>). In the project folder:

```powershell
cargo build --release
```

This builds three programs in `target\release`:

| Program | What it does |
| --- | --- |
| `idm.exe` | Downloads a URL from the command line. |
| `idm-host.exe` | Lets the browser extension send downloads to idm. |
| `idm-testserver.exe` | A local test server, for trying idm without the internet. |

To run `idm` from any folder, add `target\release` to your `PATH`, or copy
`idm.exe` to a folder that is already on it. The examples below write plain
`idm`.

## 2. Download a file

```powershell
idm https://example.com/file.zip
```

The file is saved in the current folder under the name the server gives it.
While it runs you see a single progress line that updates in place:

```text
Downloading file.zip (1.4 GiB)
 42.0%  602.3 MiB / 1.4 GiB  18.2 MiB/s  8 conn  ETA 46s
```

When it finishes, idm prints the full path of the saved file.

## 3. Choose where it goes

```powershell
idm https://example.com/file.zip -o D:\Downloads
idm https://example.com/file.zip -o "D:\My Games\file.zip"
```

- `-o` takes a folder or a full file path. Missing folders are created.
- Put a path containing spaces in quotes. (Unquoted works too, but quotes are
  safer.)
- An existing file is never overwritten; idm saves `file (1).zip` instead.

## 4. Pause and resume

Press **Ctrl-C** to pause. idm saves its progress and exits.

To resume, run **the same command again**. idm finds the `.part` file and
continues where it stopped, even after a reboot.

While a download is in progress you will see two files next to it:

| File | Meaning |
| --- | --- |
| `file.zip.part` | The download itself, filled in as it goes. |
| `file.zip.part.idm` | A small record of which bytes are done. |

When the download completes, `.part` is renamed to `file.zip` and the
`.part.idm` file is deleted. Don't delete them while a download is paused,
or it will have to start over.

## 5. How it downloads

idm splits the file into parts and fetches them over several connections at
once (4 to start, more if it helps, up to 16). Each connection writes straight
into its own section of the one `.part` file, so there is no merge step and
nothing is zipped or unzipped. You get exactly the file the server sends: a
`.rar` stays a `.rar`.

If a connection stalls or drops, only its part is retried. If a connection
is much slower than the others, it is replaced.

## 6. Check the file

If the website publishes a SHA-256 hash, pass it:

```powershell
idm https://example.com/file.iso --sha256 3f2a...e91c
```

idm keeps the file only if the hash matches.

## 7. Download from the browser (optional)

1. Register the helper once:
   ```powershell
   .\target\release\idm-host.exe install
   ```
2. In Chrome or Edge, open `chrome://extensions` (or `edge://extensions`),
   turn on **Developer mode**, click **Load unpacked**, and choose the
   `extension` folder.
3. Click the idm toolbar icon. It should show the version and your download
   folder.

Browser downloads now go to idm, including files behind a login. Settings are
in `%APPDATA%\idm\host.json`. See [commands.md](commands.md#idm-host) for
details.

## Troubleshooting

| You see | What to do |
| --- | --- |
| `error: unexpected argument ...` | A path with spaces was split. Put it in quotes: `-o "E:\New folder"`. |
| `blocked by network policy: ...` | The URL points to your own PC or local network. Add `--allow-private` if you mean it. |
| `retry 3 in 2.1s: ...` | A connection dropped and is being retried. No action needed. |
| The download stopped with an error | Run the same command again. It resumes. |
| It starts from 0% on resume | The server gives no way to tell whether the file changed (no `ETag` or `Last-Modified`), so idm can't safely resume it. |
| Slow speed | Check that you didn't pass `--limit`. Try `-c 8`. Some servers cap each connection. |
