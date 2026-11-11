# Download examples

Copy a line and replace the URL. See [commands.md](commands.md) for every
option.

## Basics

```powershell
# Save in the current folder
rdm https://example.com/file.zip

# Save in a folder (created if missing)
rdm https://example.com/file.zip -o D:\Downloads

# A folder with spaces: use quotes
rdm https://example.com/file.zip -o "E:\New folder"

# Save under a different name
rdm https://example.com/file.zip -o D:\Downloads -n backup.zip

# Same thing, as one full path
rdm https://example.com/file.zip -o "D:\Downloads\backup.zip"
```

## Speed

```powershell
# More connections for a fast server
rdm https://example.com/big.iso -c 8

# Allow up to 32 connections
rdm https://example.com/big.iso -c 8 --max-connections 32

# Limit the speed so the rest of the network stays usable
rdm https://example.com/big.iso --limit 2M
rdm https://example.com/big.iso --limit 500K

# Exactly 4 connections, no automatic changes
rdm https://example.com/big.iso -c 4 --no-adaptive
```

## Pause and resume

```powershell
rdm https://example.com/big.iso -o D:\Downloads
# ... press Ctrl-C to pause ...
rdm https://example.com/big.iso -o D:\Downloads   # same command: resumes

# The link expired overnight: run it with a fresh link from the website
rdm "https://example.com/big.iso?token=NEW" -o D:\Downloads   # continues
```

## Download manager

```powershell
# Open it
rdm

# Open it with a folder, speed limit and connection count for new downloads
rdm -o "E:\New folder" --limit 2M -c 8
```

Then, at its prompt:

```text
https://example.com/big.iso                 download into the current folder
https://example.com/big.iso D:\Games        download into D:\Games
/pause                                      pause the running download
/pause all                                  pause everything
/resume 3                                   resume download #3
/resume all                                 resume everything left unfinished
/link 3 https://example.com/new-link        continue #3 with a fresh link
/delete 3                                   delete #3 and its partial file
/dir D:\Games                               save new downloads there from now on
/limit 2M                                   limit new downloads to 2 MiB/s
/limit 3 500K                               slow download #3 down now, while it runs
/limit 3 off                                and back to full speed
/max 2                                      run two at a time; the rest wait
/clipboard off                              don't offer links I copy
/list                                       show every download
```

## Checking the file

```powershell
# Keep the file only if the hash matches
rdm https://example.com/big.iso --sha256 3f2a9c0e...e91c

# Refuse anything over 10 GiB
rdm https://example.com/file --max-size 10737418240
```

## Video

```powershell
# Download front to back, so it can play while downloading
rdm https://example.com/movie.mp4 --sequential
```

## Unreliable connections

```powershell
# Retry a connection after 10 s without data instead of 30 s
rdm https://example.com/big.iso --stall-timeout 10

# Keep trying for 3 hours if the network goes down (default: 30 minutes)
rdm https://example.com/big.iso --retry-for 180

# Show what the engine is doing (retries, reconnects)
rdm https://example.com/big.iso -v
rdm https://example.com/big.iso -vv
```

## Scripts

```powershell
# No progress line; capture the saved path
$path = rdm https://example.com/file.zip -o D:\Downloads -q
if ($LASTEXITCODE -eq 0) { "Saved to $path" }

# Download a list of URLs, one per line
Get-Content urls.txt | ForEach-Object { rdm $_ -o D:\Downloads }
```

## URLs with `&` or spaces

```powershell
# Quote URLs that contain & so PowerShell doesn't split them
rdm "https://example.com/get?id=42&token=abc" -o D:\Downloads
```

## Local network and testing

```powershell
# A file from another PC or a NAS on your network
rdm http://192.168.1.20/share/file.zip --allow-private

# Try rdm offline with the test server (in two terminals)
.\target\release\rdm-testserver.exe --port 8080 --size 1G --throttle 20M
rdm http://127.0.0.1:8080/file --allow-private -c 8
```

## Browser

```powershell
# One-time setup: builds, installs to %LOCALAPPDATA%\rdm\bin, connects the
# browser. Then load the extension folder in chrome://extensions.
.\install.cmd

# After updating rdm, install again (skip the build if you just built it)
powershell -ExecutionPolicy Bypass -File .\install.ps1 -NoBuild

# Remove it again (downloads and settings are kept)
.\install.cmd -Uninstall
```
