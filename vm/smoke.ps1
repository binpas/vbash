# SPDX-License-Identifier: GPL-3.0-only
# The GitHub smoke test, run inside the logged-in desktop session (vm/smoke.sh starts it there): checks the GStreamer
# elements with --check-media, then launches vbash with fresh settings and, unless -WarmGStreamer, an empty GStreamer
# registry as on a new CI runner, opening -Patch if given; waits up to 60 s for the window; keeps it open -HoldSeconds
# for a screenshot. A bundled vbash runs with the installed GStreamer off the PATH, as on a machine without it.
# Results go to C:\vbash\smoke.log.
param([string]$Exe = 'C:\vbash\bundle\vbash.exe', [switch]$WarmGStreamer, [int]$HoldSeconds = 10, [string]$Patch = '')
$log = 'C:\vbash\smoke.log'
Remove-Item $log, 'C:\vbash\smoke.done' -ErrorAction SilentlyContinue
function Say($line) { $line | Tee-Object -FilePath $log -Append }
try {
    $env:Path = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' + [Environment]::GetEnvironmentVariable('Path', 'User')
    if (Test-Path (Join-Path (Split-Path $Exe) 'lib\gstreamer-1.0\vbash-bundle.txt')) {
        $env:Path = ($env:Path -split ';' | Where-Object { $_ -notlike 'C:\gstreamer*' }) -join ';'
        Say 'GStreamer: bundled; the installed one is off the PATH'
    }
    $env:APPDATA = Join-Path $env:TEMP "vbash-config-$(Get-Random)"
    if (-not $WarmGStreamer) {
        $env:GST_REGISTRY = Join-Path $env:TEMP "gst-registry-$(Get-Random).bin"
        Say 'GStreamer registry: empty'
    }
    $report = 'C:\vbash\smoke-media.txt'
    $check = Start-Process -FilePath $Exe -ArgumentList '--check-media' -Wait -PassThru -RedirectStandardOutput $report
    Get-Content $report | ForEach-Object { Say "media: $_" }
    if ($check.ExitCode -ne 0) { throw "--check-media failed with exit code $($check.ExitCode)" }
    $stderr = 'C:\vbash\smoke-stderr.txt'
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $app = if ($Patch) { Start-Process -FilePath $Exe -ArgumentList "`"$Patch`"" -PassThru -RedirectStandardError $stderr }
        else { Start-Process -FilePath $Exe -PassThru -RedirectStandardError $stderr }
    while ($clock.Elapsed.TotalSeconds -lt 60) {
        $app.Refresh()
        if ($app.HasExited) { throw "vbash exited at startup: $($app.ExitCode)" }
        if ($app.MainWindowTitle -like 'vbash*') { break }
        Start-Sleep -Milliseconds 250
    }
    if ($app.MainWindowTitle -notlike 'vbash*') { throw "The vbash window did not open within 60 s (CPU $($app.TotalProcessorTime))" }
    Say "PASS: the window '$($app.MainWindowTitle)' opened after $([math]::Round($clock.Elapsed.TotalSeconds, 1)) s"
    Start-Sleep -Seconds $HoldSeconds
} catch {
    Say "FAIL: $_"
} finally {
    if ($app -and !$app.HasExited -and (!$app.CloseMainWindow() -or !$app.WaitForExit(5000))) { $app.Kill() }
    if (Test-Path $stderr) { Get-Content $stderr | ForEach-Object { Say "stderr: $_" } }
    New-Item 'C:\vbash\smoke.done' -ItemType File -Force | Out-Null
}
