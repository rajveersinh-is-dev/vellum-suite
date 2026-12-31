# Reproducible Windows runtime benchmark for Vellum Suite release binaries.
# Measures binary size, cold startup to MainWindowHandle, idle Working Set,
# idle Private Bytes, and idle CPU % over a 2-second sampling window.

param(
    [Parameter(Mandatory = $true)]
    [string]$BinDir,
    [string]$OutJson = "runtime_metrics.json",
    [int]$IdleSampleMs = 2000
)

$ErrorActionPreference = "Stop"

$apps = Get-ChildItem (Join-Path $BinDir "vellum-*.exe") | Sort-Object Name
if ($apps.Count -eq 0) {
    throw "No vellum-*.exe binaries found in $BinDir"
}

$results = @()
foreach ($exe in $apps) {
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $p = Start-Process -FilePath $exe.FullName -PassThru
    $startupMs = -1
    while ($sw.ElapsedMilliseconds -lt 15000) {
        $p.Refresh()
        if ($p.HasExited) { break }
        if ($p.MainWindowHandle -ne [IntPtr]::Zero) {
            $startupMs = $sw.ElapsedMilliseconds
            break
        }
        Start-Sleep -Milliseconds 10
    }
    if (-not $p.HasExited) {
        Start-Sleep -Milliseconds 1500
        $p.Refresh()
        $cpu1 = $p.TotalProcessorTime.TotalMilliseconds
        Start-Sleep -Milliseconds $IdleSampleMs
        $p.Refresh()
        $cpu2 = $p.TotalProcessorTime.TotalMilliseconds
        $idleCpuPct = [math]::Round((($cpu2 - $cpu1) / [double]$IdleSampleMs) * 100.0, 2)
        $wsMb = [math]::Round($p.WorkingSet64 / 1MB, 2)
        $privMb = [math]::Round($p.PrivateMemorySize64 / 1MB, 2)
        $title = $p.MainWindowTitle
        $null = $p.CloseMainWindow()
        if (-not $p.WaitForExit(1500)) { $p.Kill() }
        $results += [PSCustomObject]@{
            App         = $exe.Name
            Bytes       = $exe.Length
            SizeMB      = [math]::Round($exe.Length / 1MB, 2)
            StartupMs   = $startupMs
            IdleWS_MB   = $wsMb
            IdlePriv_MB = $privMb
            IdleCPU_Pct = $idleCpuPct
            Window      = $title
        }
    } else {
        $results += [PSCustomObject]@{
            App         = $exe.Name
            Bytes       = $exe.Length
            SizeMB      = [math]::Round($exe.Length / 1MB, 2)
            StartupMs   = -1
            IdleWS_MB   = 0
            IdlePriv_MB = 0
            IdleCPU_Pct = 0
            Window      = "EXITED($($p.ExitCode))"
        }
    }
}

$results | Format-Table -AutoSize
$results | ConvertTo-Json -Depth 3 | Out-File -FilePath $OutJson -Encoding utf8
Write-Host "Saved benchmark results to $OutJson"
