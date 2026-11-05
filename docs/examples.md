# Download examples

Copy a line and replace the URL. See [commands.md](commands.md) for every
option.

## Basics

```powershell
# Save in the current folder
idm https://example.com/file.zip

# Save in a folder (created if missing)
idm https://example.com/file.zip -o D:\Downloads

# A folder with spaces: use quotes
idm https://example.com/file.zip -o "E:\New folder"

# Save under a different name
idm https://example.com/file.zip -o D:\Downloads -n backup.zip

# Same thing, as one full path
idm https://example.com/file.zip -o "D:\Downloads\backup.zip"
```

## Speed

```powershell
# More connections for a fast server
idm https://example.com/big.iso -c 8

# Allow up to 32 connections
idm https://example.com/big.iso -c 8 --max-connections 32

# Limit the speed so the rest of the network stays usable
idm https://example.com/big.iso --limit 2M
idm https://example.com/big.iso --limit 500K

# Exactly 4 connections, no automatic changes
idm https://example.com/big.iso -c 4 --no-adaptive
```

## Pause and resume

```powershell
idm https://example.com/big.iso -o D:\Downloads
# ... press Ctrl-C to pause ...
idm https://example.com/big.iso -o D:\Downloads   # same command: resumes
```

## Checking the file

```powershell
# Keep the file only if the hash matches
idm https://example.com/big.iso --sha256 3f2a9c0e...e91c

# Refuse anything over 10 GiB
idm https://example.com/file --max-size 10737418240
```

## Video

```powershell
# Download front to back, so it can play while downloading
idm https://example.com/movie.mp4 --sequential
```

## Unreliable connections

```powershell
# Retry a connection after 10 s without data instead of 30 s
idm https://example.com/big.iso --stall-timeout 10

# Show what the engine is doing (retries, reconnects)
idm https://example.com/big.iso -v
idm https://example.com/big.iso -vv
```

## Scripts

```powershell
# No progress line; capture the saved path
$path = idm https://example.com/file.zip -o D:\Downloads -q
if ($LASTEXITCODE -eq 0) { "Saved to $path" }

# Download a list of URLs, one per line
Get-Content urls.txt | ForEach-Object { idm $_ -o D:\Downloads }
```

## URLs with `&` or spaces

```powershell
# Quote URLs that contain & so PowerShell doesn't split them
idm "https://example.com/get?id=42&token=abc" -o D:\Downloads
```

## Local network and testing

```powershell
# A file from another PC or a NAS on your network
idm http://192.168.1.20/share/file.zip --allow-private

# Try idm offline with the test server (in two terminals)
.\target\release\idm-testserver.exe --port 8080 --size 1G --throttle 20M
idm http://127.0.0.1:8080/file --allow-private -c 8
```

## Browser

```powershell
# One-time setup, then load the extension folder in chrome://extensions
.\target\release\idm-host.exe install

# Remove it again
.\target\release\idm-host.exe uninstall
```
