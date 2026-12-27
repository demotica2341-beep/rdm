# rdm

**A fast, resumable download manager for the terminal and the browser, written in Rust.**

rdm splits each file into parts and fetches them over several connections at
once. If anything interrupts it (you pause, the Wi-Fi drops, the PC shuts
down, the link expires), it continues from where it stopped.

```sh
npm install -g rdm-cli
```

For Windows (x64) and Linux (x64, glibc 2.39 or newer: Ubuntu 24.04,
Debian 13, Fedora 40). The package runs no install scripts.

## Use it

```sh
rdm https://example.com/big.iso            # download into this folder
rdm https://example.com/big.iso --limit 2M # at most 2 MiB/s
rdm -i links.txt -o downloads              # every link in a file
rdm                                        # open the download manager
rdm daemon start                           # go on with every window closed
```

Ctrl-C pauses; the same command resumes. In the download manager, paste a
link and press Enter, or type `/` for commands.

## Use it from the browser

```sh
rdm-host install
```

This connects Chrome, Edge, Brave and Firefox, and prints the folder of the
extension to load. Your browser's downloads then go to rdm.

## Update and remove

```sh
npm install -g rdm-cli@latest
```

`rdm update` leaves this copy alone, because npm manages it. On Windows,
first close rdm and your browser and run `rdm daemon stop`: Windows can't
replace programs that are running.

If you switch to another Node version with a version manager, install
rdm-cli there too and run `rdm-host install` again.

Before `npm uninstall -g rdm-cli`, run `rdm daemon autostart off`,
`rdm daemon stop` and `rdm-host uninstall`. Your downloads and settings are
kept.

## More

[Documentation](https://github.com/demotica2341-beep/rdm/tree/master/docs) ·
[Changelog](https://github.com/demotica2341-beep/rdm/blob/master/CHANGELOG.md) ·
[Issues](https://github.com/demotica2341-beep/rdm/issues)

MIT or Apache-2.0, at your option.
