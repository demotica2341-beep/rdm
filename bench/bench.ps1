# Benchmarks rdm against curl (and aria2c, if installed) on the local mock
# server. Records wall time, CPU time, and peak memory of each client.
#
#   cargo build --release -p rdm-cli -p rdm-testserver
#   powershell -ExecutionPolicy Bypass -File bench\bench.ps1
#
# Results are printed as a Markdown table.

param(
    [string]$Bin = "target\release",
    [int]$Port = 18090
)

$ErrorActionPreference = "Stop"
$rdm = Join-Path $Bin "rdm.exe"
$server = Join-Path $Bin "rdm-testserver.exe"
$curl = (Get-Command curl.exe -ErrorAction SilentlyContinue).Source
$aria = (Get-Command aria2c.exe -ErrorAction SilentlyContinue).Source
$work = Join-Path $env:TEMP "rdm-bench"

function Measure-Client([string]$exe, [string[]]$argv) {
    if (Test-Path $work) { Remove-Item -Recurse -Force $work }
    New-Item -ItemType Directory -Force $work | Out-Null
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $p = Start-Process -FilePath $exe -ArgumentList $argv -WorkingDirectory $work -PassThru -NoNewWindow `
        -RedirectStandardOutput (Join-Path $env:TEMP "rdm-bench.out") -RedirectStandardError (Join-Path $env:TEMP "rdm-bench.err")
    # Touch the handle now, or ExitCode stays empty after exit (a .NET quirk).
    $null = $p.Handle
    $peak = 0
    $cpu = [TimeSpan]::Zero
    while (-not $p.HasExited) {
        try {
            $p.Refresh()
            if ($p.PeakWorkingSet64 -gt $peak) { $peak = $p.PeakWorkingSet64 }
            $cpu = $p.TotalProcessorTime
        } catch {}
        Start-Sleep -Milliseconds 50
    }
    $p.WaitForExit()
    $sw.Stop()
    if ($p.ExitCode -ne 0) { throw "$exe exited with $($p.ExitCode): $(Get-Content (Join-Path $env:TEMP 'rdm-bench.err') -Raw)" }
    $file = Get-ChildItem $work -File | Select-Object -First 1
    $hash = (Get-FileHash $file.FullName -Algorithm SHA256).Hash.ToLower()
    [pscustomobject]@{ Seconds = $sw.Elapsed.TotalSeconds; CpuSeconds = $cpu.TotalSeconds; PeakMiB = $peak / 1MB; Sha = $hash; Bytes = $file.Length }
}

function Run-Scenario([string]$name, [string[]]$serverArgs) {
    $srv = Start-Process -FilePath $server -ArgumentList (@("--port", "$Port") + $serverArgs) -PassThru -NoNewWindow `
        -RedirectStandardOutput (Join-Path $env:TEMP "rdm-srv.out")
    # The server hashes the whole file before it prints its ready line.
    $expected = $null
    for ($i = 0; $i -lt 600 -and -not $expected; $i++) {
        Start-Sleep -Milliseconds 100
        $out = Get-Content (Join-Path $env:TEMP "rdm-srv.out") -Raw -ErrorAction SilentlyContinue
        if ($out -and $out -match "sha256=([0-9a-f]{64})") { $expected = $Matches[1] }
    }
    if (-not $expected) { Stop-Process -Id $srv.Id -Force; throw "server did not start" }
    $url = "http://127.0.0.1:$Port/file"
    $clients = [ordered]@{
        "curl"                      = @($curl, @("-s", "-o", "file", $url))
        "rdm -c 1 --no-adaptive"    = @($rdm, @($url, "-o", ".", "-q", "--allow-private", "-c", "1", "--no-adaptive"))
        "rdm -c 8 --no-adaptive"    = @($rdm, @($url, "-o", ".", "-q", "--allow-private", "-c", "8", "--no-adaptive"))
        "rdm (adaptive, 4 to 16)"   = @($rdm, @($url, "-o", ".", "-q", "--allow-private"))
    }
    if ($aria) { $clients["aria2c -x16 -s16"] = @($aria, @("-q", "-x16", "-s16", "-o", "file", $url)) }
    try {
        foreach ($k in $clients.Keys) {
            $exe, $argv = $clients[$k]
            $r = Measure-Client $exe $argv
            $ok = if ($r.Sha -eq $expected) { "ok" } else { "MISMATCH" }
            $mibs = ($r.Bytes / 1MB) / $r.Seconds
            "| $name | $k | {0:N2} | {1:N1} | {2:N2} | {3:N1} | $ok |" -f $r.Seconds, $mibs, $r.CpuSeconds, $r.PeakMiB
        }
    } finally {
        Stop-Process -Id $srv.Id -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 300
    }
}

"| Scenario | Client | Time (s) | MiB/s | CPU (s) | Peak memory (MiB) | SHA-256 |"
"| --- | --- | ---: | ---: | ---: | ---: | --- |"
Run-Scenario "256 MiB, 5 MiB/s per connection" @("--size", "256M", "--throttle", "5M")
Run-Scenario "1 GiB, unthrottled loopback" @("--size", "1G")
if (-not $aria) { "" ; "aria2c not found on PATH; its rows are omitted." }
