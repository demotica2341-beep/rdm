# Command reference

## idm

```text
idm [OPTIONS] <URL>
```

`<URL>` is the http or https address to download. Put it in quotes if it
contains `&`.

### Where to save

| Option | Meaning | Default |
| --- | --- | --- |
| `-o <PATH>`, `--output-dir`, `--output`, `--dir`, `--path`, `-d` | A folder to save into, or a full file path. | `.` (current folder) |
| `-n <NAME>`, `--name` | File name to use instead of the server's. | server's name |

`-o` counts as a **file path** when the path is an existing file, or when it
doesn't exist yet and ends in an extension such as `.iso`, `.rar` or `.zip`.
Otherwise it's a **folder**. End a path with `\` to force a folder whose name
contains a dot (`-o "D:\v1.2\"`). With `-n`, `-o` is always a folder.

### Speed and connections

| Option | Meaning | Default |
| --- | --- | --- |
| `-c <N>`, `--connections` | Connections to start with. | 4 |
| `--max-connections <N>` | Most connections idm may grow to. | 16 |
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
`$path = idm URL -q` captures it.

## idm-host

The browser starts `idm-host` itself. You only run it to register it.

| Command | Meaning |
| --- | --- |
| `idm-host install` | Register for Chrome, Edge, Chromium and Brave (current user, no admin needed). Run again after moving the `.exe`. |
| `idm-host install --extension-id <ID>` | Allow a different extension ID. Repeat the option to allow several. |
| `idm-host uninstall` | Remove the registration. |
| `idm-host --help` | Show help and the settings file location. |
| `idm-host --version` | Show the version. |

Settings file: `%APPDATA%\idm\host.json` (Linux: `~/.config/idm/host.json`).
Set `IDM_HOST_CONFIG` to use a different file.

| Setting | Meaning | Default |
| --- | --- | --- |
| `downloadDir` | Where browser downloads are saved. | your Downloads folder |
| `connections` | Connections per download to start with. | 8 |
| `maxConnections` | Most connections per download. | 16 |
| `maxJobs` | Downloads running at once; the rest wait in a queue. | 3 |
| `rateLimit` | Speed limit in bytes per second, or `null`. | `null` |
| `allowPrivate` | Allow local-network addresses. | `false` |

Set the environment variable `IDM_LOG=debug` to get host logs on stderr
(Chrome shows them when started with `--enable-logging`).

## idm-testserver

A local server for trying idm without the internet.

```text
idm-testserver [--port N] [--size 1G] [--throttle 5M] [--uneven 8M,512K] [--no-ranges]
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
| `$env:IDM_CRASH_ITERS=100; cargo test -p idm-cli --test crash -- --nocapture` | Kill and resume a download 100 times. |
| `cargo test --release -p idm-core --test perf -- --ignored --nocapture --test-threads=1` | Speed benchmarks. |
