<#
.SYNOPSIS
  Checks the extension in Firefox: lints the Firefox build, then loads it
  into a headless Firefox and checks that Firefox starts rdm-host.

  Needs Firefox, Node (web-ext is installed into a temporary folder, which
  takes a minute), and a registered host: run `rdm-host install` (or
  install.cmd) first.

  The test Firefox uses a throwaway profile and its own download list and
  settings, and only that Firefox is closed afterwards.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File scripts\firefox_check.ps1
#>
param(
    [string]$Firefox = "$env:ProgramFiles\Mozilla Firefox\firefox.exe"
)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
if (-not (Test-Path $Firefox)) { throw "Firefox not found at $Firefox (pass -Firefox <path>)" }
$key = 'HKCU:\Software\Mozilla\NativeMessagingHosts\com.rdm.host'
if (-not (Test-Path $key)) { throw 'rdm-host is not registered for Firefox. Run rdm-host install first.' }

$work = Join-Path $env:TEMP "rdm-firefox-check-$PID"
New-Item -ItemType Directory "$work\dl" -Force | Out-Null
$ext = Join-Path $work 'ext'
Copy-Item (Join-Path $root 'extension') $ext -Recurse
Move-Item (Join-Path $ext 'manifest.firefox.json') (Join-Path $ext 'manifest.json') -Force

$fails = 0
function Check($ok, $what) {
    if ($ok) { Write-Host "ok   $what" } else { Write-Host "FAIL $what"; $script:fails++ }
}

Push-Location $work
try {
    # Through cmd: Windows PowerShell turns a program's warnings on stderr
    # into errors, and npm prints deprecation warnings there.
    cmd /c "npm init -y >nul 2>&1 & npm install web-ext@8 --silent >nul 2>&1"
    $webext = Join-Path $work 'node_modules\.bin\web-ext.cmd'
    if (-not (Test-Path $webext)) { throw 'could not install web-ext (is Node installed and online?)' }
    $lint = (cmd /c "`"$webext`" lint --source-dir ext 2>&1" | Out-String)
    Check ($lint -match 'errors\s+0' -and $lint -match 'warnings\s+0') 'the Firefox build passes web-ext lint'

    # The host Firefox starts gets a download list and settings of its own.
    '{"downloadDir": "' + ("$work\dl" -replace '\\', '\\') + '"}' | Set-Content "$work\host.json" -Encoding ascii
    $env:RDM_HOME = "$work\home"
    $env:RDM_NO_NOTIFY = "1"
    $env:RDM_HOST_CONFIG = "$work\host.json"
    $before = @(Get-Process rdm-host -ErrorAction SilentlyContinue | ForEach-Object Id)
    $run = Start-Process -FilePath $webext -PassThru -WindowStyle Hidden `
        -RedirectStandardOutput "$work\out.txt" -RedirectStandardError "$work\err.txt" `
        -ArgumentList 'run', '--source-dir', 'ext', '--firefox', "`"$Firefox`"", '--no-input', '--no-reload', '--args=--headless'

    $found = $null
    for ($i = 0; $i -lt 60 -and -not $found; $i++) {
        Start-Sleep -Seconds 1
        $found = Get-CimInstance Win32_Process -Filter "Name='rdm-host.exe'" |
            Where-Object { $before -notcontains $_.ProcessId -and $_.CommandLine -match 'firefox\.json' } |
            Select-Object -First 1
    }
    Check ([bool]$found) 'Firefox loaded the extension and started rdm-host'
    if ($found) {
        Check ($found.CommandLine -match 'rdm@rdm-downloader') '  with the extension ID rdm-host allows'
        $parent = Get-CimInstance Win32_Process -Filter "ProcessId=$($found.ParentProcessId)"
        Check ($parent.Name -eq 'firefox.exe') '  as a child of firefox.exe'
    } else {
        Get-Content "$work\out.txt", "$work\err.txt" -ErrorAction SilentlyContinue | Select-Object -Last 15
    }

    # Close only the test Firefox (headless, throwaway profile) and web-ext.
    Get-CimInstance Win32_Process |
        Where-Object { ($_.Name -eq 'firefox.exe' -and $_.CommandLine -match '-headless') -or ($_.Name -eq 'node.exe' -and $_.CommandLine -match 'web-ext') } |
        ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    if ($found) {
        Start-Sleep -Seconds 2
        Check (-not (Get-Process -Id $found.ProcessId -ErrorAction SilentlyContinue)) 'rdm-host exits when Firefox closes'
    }
} finally {
    Pop-Location
    Remove-Item Env:RDM_HOME, Env:RDM_NO_NOTIFY, Env:RDM_HOST_CONFIG -ErrorAction SilentlyContinue
    Start-Sleep -Seconds 1
    Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
}
if ($fails) { Write-Host "$fails FAILED"; exit 1 }
Write-Host 'all Firefox checks passed'
