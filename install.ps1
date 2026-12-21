<#
.SYNOPSIS
  Installs rdm for the current user: copies the programs to
  %LOCALAPPDATA%\rdm\bin, adds that folder to PATH, and connects the
  browser extension. No admin rights needed.

  From a release download (rdm.exe and rdm-host.exe next to this script)
  it installs those. From the source code it builds them first, which
  needs Rust.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File .\install.ps1
  Or double-click install.cmd.

.PARAMETER NoBuild
  Use the programs already in target\release instead of building.

.PARAMETER Uninstall
  Removes the browser registration, the programs and the PATH entry.
  Downloads, the download list and settings are kept.
#>
param(
    [switch]$NoBuild,
    [switch]$Uninstall
)

$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$bin = Join-Path $env:LOCALAPPDATA 'rdm\bin'
$programs = @('rdm.exe', 'rdm-host.exe')

# A release download has the programs next to this script; the source tree
# has them in target\release after a build.
$prebuilt = -not ($programs | Where-Object { -not (Test-Path (Join-Path $root $_)) })
$from = if ($prebuilt) { $root } else { Join-Path $root 'target\release' }
if ($prebuilt) { $NoBuild = $true }

function Step($text) { Write-Host "==> $text" -ForegroundColor Cyan }
function Done($text) { Write-Host "    $text" -ForegroundColor Green }
function Note($text) { Write-Host "    $text" }

# PATH is changed by adding or removing one entry. It is never rewritten
# from this session's copy, which would drop entries added elsewhere.
function Get-UserPathParts {
    $raw = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (-not $raw) { return @() }
    return @($raw -split ';' | Where-Object { $_ -ne '' })
}

function Add-UserPath($dir) {
    $parts = Get-UserPathParts
    if ($parts | Where-Object { $_.TrimEnd('\') -ieq $dir.TrimEnd('\') }) {
        Done "$dir is already on your PATH"
        return
    }
    [Environment]::SetEnvironmentVariable('Path', (($parts + $dir) -join ';'), 'User')
    Done "added $dir to your PATH (open a new terminal to use it)"
}

function Remove-UserPath($dir) {
    $parts = Get-UserPathParts
    $kept = @($parts | Where-Object { $_.TrimEnd('\') -ine $dir.TrimEnd('\') })
    if ($kept.Count -ne $parts.Count) {
        [Environment]::SetEnvironmentVariable('Path', ($kept -join ';'), 'User')
        Done "removed $dir from your PATH"
    }
}

if ($Uninstall) {
    Step 'Removing rdm'
    $rdmExe = Join-Path $bin 'rdm.exe'
    if (Test-Path $rdmExe) {
        # The background service: don't start it at login, and end it.
        # cmd swallows the output (an rdm from before 0.3.0 has no service).
        cmd /c "`"$rdmExe`" daemon autostart off >nul 2>&1"
        cmd /c "`"$rdmExe`" daemon stop >nul 2>&1"
        for ($i = 0; $i -lt 40; $i++) {
            $state = cmd /c "`"$rdmExe`" daemon status 2>nul"
            if (-not ($state -match 'service:\s+running')) { break }
            Start-Sleep -Milliseconds 500
        }
    }
    Remove-Item 'HKCU:\Software\Classes\AppUserModelId\rdm.DownloadManager' -Recurse -Force -ErrorAction SilentlyContinue
    $hostExe = Join-Path $bin 'rdm-host.exe'
    if (Test-Path $hostExe) { & $hostExe uninstall | ForEach-Object { Note $_ } }
    Remove-UserPath $bin
    if (Test-Path $bin) {
        Remove-Item $bin -Recurse -Force -ErrorAction SilentlyContinue
        if (Test-Path $bin) { Note "Close your browser and delete $bin by hand." } else { Done "deleted $bin" }
    }
    foreach ($keptExt in (Join-Path $env:LOCALAPPDATA 'rdm\extension'), (Join-Path $env:LOCALAPPDATA 'rdm\extension-firefox')) {
        if (Test-Path $keptExt) {
            Remove-Item $keptExt -Recurse -Force -ErrorAction SilentlyContinue
            Done "deleted $keptExt"
        }
    }
    Note 'Remove the extension in chrome://extensions. Your downloads and settings are kept.'
    exit 0
}

# ---- build -----------------------------------------------------------------

if (-not $NoBuild) {
    Step 'Building rdm (the first build takes a few minutes)'
    $cargo = (Get-Command cargo -ErrorAction SilentlyContinue).Source
    if (-not $cargo) {
        $guess = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
        if (Test-Path $guess) {
            $cargo = $guess
            Note "cargo isn't on your PATH; using $guess"
            Add-UserPath (Split-Path $guess)
        }
    }
    if (-not $cargo) {
        Write-Host ''
        Write-Host 'Rust is not installed. Get it from https://rustup.rs, then run this again.' -ForegroundColor Yellow
        exit 1
    }
    # If the browser was set up to run rdm-host.exe from target\release, it
    # may be running now, and Windows won't let cargo replace a running
    # program. It can be renamed, though: move it aside and build.
    $built = Join-Path $root 'target\release\rdm-host.exe'
    if (Test-Path $built) {
        try {
            [IO.File]::Open($built, 'Open', 'ReadWrite', 'None').Close()
        } catch {
            Remove-Item "$built.old" -Force -ErrorAction SilentlyContinue
            Rename-Item $built 'rdm-host.exe.old' -Force
            Note 'rdm-host.exe in target\release was in use by the browser; moved it aside'
        }
    }
    & $cargo build --release --manifest-path (Join-Path $root 'Cargo.toml')
    if ($LASTEXITCODE -ne 0) { throw 'The build failed; see the messages above.' }
    Done 'built'
}

# ---- copy ------------------------------------------------------------------

Step "Copying the programs to $bin"
New-Item -ItemType Directory -Force $bin | Out-Null
foreach ($p in $programs) {
    $src = Join-Path $from $p
    if (-not (Test-Path $src)) { throw "$src is missing. Run without -NoBuild." }
    # Files from a downloaded zip carry a "came from the internet" mark that
    # makes Windows ask before running them. This is the user's own install.
    Unblock-File $src -ErrorAction SilentlyContinue
    $dst = Join-Path $bin $p
    try {
        Copy-Item $src $dst -Force
    } catch {
        # The browser may be running the old rdm-host.exe. Windows lets a
        # running program be renamed, so move it aside and copy again.
        $old = "$dst.old"
        Remove-Item $old -Force -ErrorAction SilentlyContinue
        Rename-Item $dst (Split-Path $old -Leaf) -Force
        Copy-Item $src $dst -Force
        Note "$p was in use; the browser switches to the new one on its next start"
    }
    Done $p
}
Get-ChildItem $bin -Filter '*.old' -ErrorAction SilentlyContinue |
    ForEach-Object { Remove-Item $_.FullName -Force -ErrorAction SilentlyContinue }

Add-UserPath $bin

# ---- connect the browser ---------------------------------------------------

Step 'Connecting the browser extension'
& (Join-Path $bin 'rdm-host.exe') install | ForEach-Object { Note $_ }
if ($LASTEXITCODE -ne 0) { throw 'rdm-host install failed; see the messages above.' }

# Firefox needs its own manifest: the same files with manifest.firefox.json
# in place of manifest.json.
function New-FirefoxExtension($from, $to) {
    Remove-Item $to -Recurse -Force -ErrorAction SilentlyContinue
    Copy-Item $from $to -Recurse -Force
    Move-Item (Join-Path $to 'manifest.firefox.json') (Join-Path $to 'manifest.json') -Force
}

$ext = Join-Path $root 'extension'
$extFirefox = Join-Path $root 'extension-firefox'
if (-not (Test-Path $extFirefox)) {
    # From the source code: build it next to the other build output.
    $extFirefox = Join-Path $root 'target\extension-firefox'
    New-FirefoxExtension $ext $extFirefox
}
if ($prebuilt) {
    # The browser loads an unpacked extension from where it sits. Keep a
    # copy next to the programs, so deleting the downloaded folder later
    # doesn't break it.
    $kept = Join-Path $env:LOCALAPPDATA 'rdm\extension'
    Remove-Item $kept -Recurse -Force -ErrorAction SilentlyContinue
    Copy-Item $ext $kept -Recurse -Force
    $ext = $kept
    Done "extension copied to $ext"
    $keptFirefox = Join-Path $env:LOCALAPPDATA 'rdm\extension-firefox'
    Remove-Item $keptFirefox -Recurse -Force -ErrorAction SilentlyContinue
    Copy-Item $extFirefox $keptFirefox -Recurse -Force
    $extFirefox = $keptFirefox
}
Write-Host ''
Write-Host 'Almost done. Load the extension once:' -ForegroundColor Cyan
Note '1. Open chrome://extensions (Edge: edge://extensions, Brave: brave://extensions).'
Note '2. Turn on Developer mode.'
Note "3. Click 'Load unpacked' and choose: $ext"
Note "   (If you loaded it before, click its reload button instead.)"
Note '4. A setup page opens and turns green when everything is connected.'
Write-Host ''
Note 'Firefox: open about:debugging, click This Firefox, then Load Temporary Add-on,'
Note "and choose manifest.json in: $extFirefox"
Note '(Firefox removes a temporary add-on when it closes; load it again next time.)'
Write-Host ''
Note "From a new terminal: 'rdm' opens the download manager, 'rdm <link>' downloads."
Note 'To remove everything later: .\install.ps1 -Uninstall'

# Show the folder to pick in 'Load unpacked'.
try { Start-Process explorer.exe $ext } catch { }
