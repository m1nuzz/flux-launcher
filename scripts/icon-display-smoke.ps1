#requires -Version 5.1
<#
.SYNOPSIS
    Benchmarks how fast a Flux Launcher build decodes and displays result-row icons.

.DESCRIPTION
    Drives a parked launcher window with posted window messages and reads three of
    the app's own instrumentation streams: the paint trace (FLUX_PAINT_TRACE_FILE),
    the per-row icon probe (FLUX_ICON_PROBE_FILE) and the windui frame renderer
    profile (WINDUI_PROF=1, redirected stderr).

    For every query it reports:
      * how long the final query state waited for its icons to be loaded and
        propagated to the tree (last awaited icon load -> icon-refresh),
      * how many shell extractions and icon repaints the page cost,
      * how many row rebuilds showed a placeholder icon vs a ready one,
      * how much frame time the renderer spent drawing images, including the
        p95 of full 16-icon frames and the count of upload-burst frames.

    Repeating a query in -QueryList measures a warm page: no awaited icon load
    and no icon propagation repaint are expected. Idle warm-up extractions may
    still run in the background and are reported separately. -Compare runs a
    second executable through the identical sequence and prints both totals.

    The window is parked off-screen (WINDUI_SMOKE_PARK) and shown without taking
    foreground (WINDUI_SMOKE_NO_FOREGROUND), so the run neither steals focus nor
    minimizes a fullscreen game. Input is posted with WM_CHAR and WM_KEYDOWN,
    never typed as physical keystrokes.

.EXAMPLE
    scripts/icon-display-smoke.ps1 -Executable target\release\flux-launcher.exe

.EXAMPLE
    scripts/icon-display-smoke.ps1 -Executable .\new.exe -Compare .\old.exe `
        -QueryList 'steam;steam;ext:pdf;ext:pdf;ext:mp4;ext:mp4'
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Executable,
    [string]$Compare,
    [string]$QueryList = 'steam;steam;ext:pdf;ext:pdf;ext:mp4;ext:mp4',
    [int]$InterKeyMs = 90,
    [int]$SettleMs = 2200,
    [int]$IdleBeforeMs = 2500,
    [int]$IconBudgetMs = 150,
    [int]$DisplayBudgetMs = 500,
    [string]$OutDir = (Join-Path $env:TEMP 'flux-icon-display')
)

$ErrorActionPreference = 'Stop'
if (-not (Test-Path $Executable)) { throw "Executable not found: $Executable" }
if ($Compare -and -not (Test-Path $Compare)) { throw "Compare executable not found: $Compare" }

$helper = @'
using System;
using System.Runtime.InteropServices;
using System.Threading;

public static class IconSmokeInput {
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }

    public delegate bool EnumProc(IntPtr hWnd, IntPtr arg);

    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr arg);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint pid);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hWnd, uint msg, UIntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] public static extern uint MapVirtualKey(uint vk, uint mapType);

    public static IntPtr FindWindow(uint pid) {
        IntPtr found = IntPtr.Zero;
        EnumWindows(delegate(IntPtr h, IntPtr a) {
            uint p;
            GetWindowThreadProcessId(h, out p);
            if (p == pid && IsWindowVisible(h)) { found = h; return false; }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static void Backspace(IntPtr h) {
        uint scan = MapVirtualKey(0x08, 0);
        PostMessage(h, 0x0100, new UIntPtr(0x08), new IntPtr((long)(scan << 16 | 1u)));
        PostMessage(h, 0x0101, new UIntPtr(0x08),
            new IntPtr((long)((scan << 16) | 1u | 0x40000000u | unchecked((int)0xC0000000u))));
    }

    public static void TypeChar(IntPtr h, char c) {
        PostMessage(h, 0x0102, new UIntPtr((uint)c), IntPtr.Zero);
    }
}
'@
Add-Type -TypeDefinition $helper
$queries = @($QueryList -split ';' | Where-Object { $_ -ne '' })
if ($queries.Count -eq 0) { throw 'QueryList must contain at least one query' }

# The launcher keeps FLUX_PAINT_TRACE_FILE open for appending while the smoke test
# is sampling it, so reads must allow another process to hold a write handle.
function Read-SharedText([string]$Path, [long]$Offset = 0, [int]$Length = -1) {
    if (-not (Test-Path $Path)) { return $null }
    $stream = New-Object System.IO.FileStream(
        $Path,
        [System.IO.FileMode]::Open,
        [System.IO.FileAccess]::Read,
        [System.IO.FileShare]::ReadWrite)
    try {
        if ($Offset -gt 0) { [void]$stream.Seek($Offset, [System.IO.SeekOrigin]::Begin) }
        if ($Length -ge 0) {
            $buffer = New-Object byte[] $Length
            $read = 0
            while ($read -lt $Length) {
                $count = $stream.Read($buffer, $read, $Length - $read)
                if ($count -le 0) { break }
                $read += $count
            }
            return [System.Text.Encoding]::UTF8.GetString($buffer, 0, $read)
        }
        $reader = New-Object System.IO.StreamReader($stream, [System.Text.Encoding]::UTF8)
        try { return $reader.ReadToEnd() } finally { $reader.Dispose() }
    } finally {
        $stream.Dispose()
    }
}

function Get-TraceEvents([string]$Path) {
    $text = Read-SharedText $Path
    if ($null -eq $text) { return @() }
    $events = @()
    foreach ($line in ($text -split "`r?`n")) {
        if ($line -match '^t=(\d+) unix=(\d+) seq=(\d+) event=([a-z-]+) ?(.*)$') {
            $events += [pscustomobject]@{
                t = [long]$Matches[1]
                unix = [long]$Matches[2]
                seq = [int]$Matches[3]
                event = $Matches[4]
                detail = $Matches[5]
            }
        }
    }
    return $events
}

function Get-ImageFrames([string]$Path) {
    $text = Read-SharedText $Path
    if ($null -eq $text) { return @() }
    $frames = @()
    foreach ($line in ($text -split "`r?`n")) {
        if ($line -match '^\[prof\] (\w+) ([\d.]+)ms\s+(.*)$') {
            $totalMs = [double]$Matches[2]
            $detail = $Matches[3]
            $imageMs = 0.0
            $imageCount = 0
            if ($detail -match 'image ([\d.]+)ms\((\d+)\)') {
                $imageMs = [double]$Matches[1]
                $imageCount = [int]$Matches[2]
            }
            $frames += [pscustomobject]@{
                totalMs = $totalMs
                imageMs = $imageMs
                images = $imageCount
            }
        }
    }
    return $frames
}

function Invoke-Build([string]$Exe, [string]$Label) {
    $root = Join-Path $OutDir $Label
    if (Test-Path $root) { Remove-Item -Recurse -Force $root }
    New-Item -ItemType Directory -Force -Path (Join-Path $root 'appdata\FluxLauncher') | Out-Null
    $realStartMenu = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu'
    $scratchStartMenu = Join-Path $root 'appdata\Microsoft\Windows\Start Menu'
    if (Test-Path $realStartMenu) {
        New-Item -ItemType Directory -Force -Path (Split-Path $scratchStartMenu) | Out-Null
        if (-not (Test-Path $scratchStartMenu)) {
            & cmd /c mklink /J "$scratchStartMenu" "$realStartMenu" | Out-Null
        }
    }
    $settings = Join-Path $env:APPDATA 'FluxLauncher\settings.json'
    if (Test-Path $settings) {
        Copy-Item -Path $settings -Destination (Join-Path $root 'appdata\FluxLauncher\settings.json') -Force
    }
    $trace = Join-Path $root 'paint.log'
    $probe = Join-Path $root 'icons.log'
    $prof = Join-Path $root 'windui-prof.log'

    $previousAppData = $env:APPDATA
    $env:APPDATA = Join-Path $root 'appdata'
    $env:FLUX_DISABLE_SINGLE_INSTANCE = '1'
    $env:FLUX_DISABLE_UPDATE_CHECKS = '1'
    $env:FLUX_DISABLE_EVERYTHING_PROMPT = '1'
    $env:WINDUI_SMOKE_NO_FOREGROUND = '1'
    $env:WINDUI_SMOKE_PARK = '1'
    $env:WINDUI_PROF = '1'
    $env:FLUX_PAINT_TRACE_FILE = $trace
    $env:FLUX_ICON_PROBE_FILE = $probe
    $process = $null
    try {
        $process = Start-Process -FilePath $Exe -PassThru -RedirectStandardError $prof
        $handle = [IntPtr]::Zero
        for ($wait = 0; $wait -lt 150 -and $handle -eq [IntPtr]::Zero; $wait++) {
            $handle = [IconSmokeInput]::FindWindow([uint32]$process.Id)
            if ($handle -eq [IntPtr]::Zero) { Start-Sleep -Milliseconds 100 }
        }
        if ($handle -eq [IntPtr]::Zero) { throw "$Label : parked launcher window never appeared" }
        Start-Sleep -Milliseconds $IdleBeforeMs

        $rows = @()
        foreach ($query in $queries) {
            for ($k = 0; $k -lt 48; $k++) {
                [IconSmokeInput]::Backspace($handle)
                Start-Sleep -Milliseconds 4
            }
            Start-Sleep -Milliseconds 600
            $events = @(Get-TraceEvents $trace)
            $startSeq = if ($events.Count -gt 0) { $events[-1].seq } else { -1 }
            $probeOffset = if (Test-Path $probe) { (Get-Item $probe).Length } else { 0 }
            foreach ($ch in $query.ToCharArray()) {
                [IconSmokeInput]::TypeChar($handle, $ch)
                Start-Sleep -Milliseconds $InterKeyMs
            }
            Start-Sleep -Milliseconds $SettleMs
            $events = @(Get-TraceEvents $trace | Where-Object { $_.seq -gt $startSeq })
            $queryEvents = @($events | Where-Object { $_.event -eq 'query' })
            $lastQuery = if ($queryEvents.Count -gt 0) { $queryEvents[-1] } else { $null }
            $qUnix = if ($lastQuery) { $lastQuery.unix } else { 0 }
            $loads = @($events | Where-Object { $_.event -eq 'icon-loaded' -and $_.unix -ge $qUnix })
            $awaited = @($loads | Where-Object { $_.detail -match 'awaited=1' })
            $extracted = @($loads | Where-Object { $_.detail -match 'extracted=1' })
            $refreshes = @($events | Where-Object { $_.event -eq 'icon-refresh' -and $_.unix -ge $qUnix })
            $writes = @($events | Where-Object { $_.event -eq 'list-write' })
            $rowBuilds = @()
            $probeText = Read-SharedText $probe $probeOffset
            if ($null -ne $probeText -and $probeText.Length -gt 0) {
                $rowBuilds = @($probeText -split "`r?`n" | Where-Object { $_ -match 'initial_loaded=' })
            }
            $placeholders = @($rowBuilds | Where-Object { $_ -match 'initial_loaded=false' }).Count
            $ready = @($rowBuilds | Where-Object { $_ -match 'initial_loaded=true' }).Count
            # Paint trace events are ordered by (unix, seq); two events in the same
            # millisecond can appear in either unix order.
            $lastLoad = if ($awaited.Count -gt 0) { @($awaited | Sort-Object unix, seq)[-1] } else { $null }
            $refresh = if ($null -ne $lastLoad) {
                @($refreshes | Where-Object {
                    $_.unix -gt $lastLoad.unix -or ($_.unix -eq $lastLoad.unix -and $_.seq -ge $lastLoad.seq)
                } | Sort-Object unix, seq)[0]
            } elseif ($refreshes.Count -gt 0) {
                @($refreshes | Sort-Object unix, seq)[0]
            } else { $null }
            $propagationMs = if ($null -ne $lastLoad -and $null -ne $refresh) { $refresh.unix - $lastLoad.unix } else { $null }
            $displayMs = if ($null -ne $qUnix -and $null -ne $refresh) { $refresh.unix - $qUnix } else { $null }
            $rows += [pscustomobject]@{
                query = $query
                listWrites = $writes.Count
                rowBuilds = $rowBuilds.Count
                rowsReady = $ready
                rowsPlaceholder = $placeholders
                extractions = $extracted.Count
                awaitedLoads = $awaited.Count
                iconRefreshes = $refreshes.Count
                displayMs = $displayMs
                propagationMs = $propagationMs
            }
        }
        $frames = @(Get-ImageFrames $prof)
        $full16 = @($frames | Where-Object { $_.images -eq 16 })
        $p95 = $null
        if ($full16.Count -gt 0) {
            $sorted = @($full16 | Sort-Object imageMs)
            $rank95 = [Math]::Max(0, [int][Math]::Ceiling($sorted.Count * 0.95) - 1)
            $p95 = $sorted[[Math]::Min($sorted.Count - 1, $rank95)].imageMs
        }
        return [pscustomobject]@{
            label = $Label
            rows = $rows
            imageMsTotal = [Math]::Round(($frames | Measure-Object -Property imageMs -Sum).Sum, 2)
            full16Frames = $full16.Count
            full16P95Ms = if ($null -ne $p95) { [Math]::Round($p95, 3) } else { 0.0 }
            uploadBursts = @($full16 | Where-Object { $_.imageMs -gt 0.3 }).Count
        }
    } finally {
        if ($null -ne $process -and !$process.HasExited) {
            Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
        }
        $env:APPDATA = $previousAppData
        Remove-Item Env:FLUX_DISABLE_SINGLE_INSTANCE -ErrorAction SilentlyContinue
        Remove-Item Env:FLUX_DISABLE_UPDATE_CHECKS -ErrorAction SilentlyContinue
        Remove-Item Env:FLUX_DISABLE_EVERYTHING_PROMPT -ErrorAction SilentlyContinue
        Remove-Item Env:WINDUI_SMOKE_NO_FOREGROUND -ErrorAction SilentlyContinue
        Remove-Item Env:WINDUI_SMOKE_PARK -ErrorAction SilentlyContinue
        Remove-Item Env:WINDUI_PROF -ErrorAction SilentlyContinue
        Remove-Item Env:FLUX_PAINT_TRACE_FILE -ErrorAction SilentlyContinue
        Remove-Item Env:FLUX_ICON_PROBE_FILE -ErrorAction SilentlyContinue
    }
}

$violations = New-Object System.Collections.Generic.List[string]
$reports = @()
$reports += Invoke-Build $Executable 'build'
if ($Compare) { $reports += Invoke-Build $Compare 'compare' }

foreach ($report in $reports) {
    Write-Host ''
    Write-Host ("{0} ({1})" -f $report.label, $(if ($report.label -eq 'build') { $Executable } else { $Compare }))
    Write-Host '   query          writes  builds  ready/ph  extract  awaited  refresh  displayMs  propMs'
    foreach ($row in $report.rows) {
        $display = if ($null -ne $row.displayMs) { "$($row.displayMs)" } else { '-' }
        $prop = if ($null -ne $row.propagationMs) { "$($row.propagationMs)" } else { '-' }
        Write-Host ("   {0,-14} {1,6}  {2,6}  {3,4}/{4,-3}  {5,7}  {6,7}  {7,7}  {8,9}  {9,6}" -f `
            $row.query, $row.listWrites, $row.rowBuilds, $row.rowsReady, $row.rowsPlaceholder,
            $row.extractions, $row.awaitedLoads, $row.iconRefreshes, $display, $prop)
        if ($row.rowBuilds -eq 0 -or $row.rowsReady -eq 0) {
            $violations.Add("$($report.label): '$($row.query)' showed no ready result rows")
        }
        if ($row.iconRefreshes -gt 1) {
            $violations.Add("$($report.label): '$($row.query)' repainted icons $($row.iconRefreshes) times after settling (expected at most 1)")
        }
        if ($null -ne $row.propagationMs -and ($row.propagationMs -lt 0 -or $row.propagationMs -gt $IconBudgetMs)) {
            $violations.Add("$($report.label): '$($row.query)' propagated icons $($row.propagationMs) ms after the last load (budget 0..${IconBudgetMs}ms)")
        }
        if ($row.awaitedLoads -gt 0 -and $null -eq $row.displayMs) {
            $violations.Add("$($report.label): '$($row.query)' awaited shell icons but never repainted the page")
        }
        if ($null -ne $row.displayMs -and $row.displayMs -gt $DisplayBudgetMs) {
            $violations.Add("$($report.label): '$($row.query)' took $($row.displayMs) ms to display icons (budget ${DisplayBudgetMs}ms)")
        }
    }
    Write-Host ("   image paint: total {0} ms, 16-icon frames {1}, p95 {2} ms, upload bursts {3}" -f `
        $report.imageMsTotal, $report.full16Frames, $report.full16P95Ms, $report.uploadBursts)
}

# A repeated query must not block on an awaited shell load or repaint icons for
# rows already shown. Background idle warm-up extractions are allowed.
for ($i = 1; $i -lt $queries.Count; $i++) {
    if ($queries[$i] -ne $queries[$i - 1]) { continue }
    foreach ($report in $reports) {
        $row = $report.rows[$i]
        if ($row.awaitedLoads -gt 0 -or $row.iconRefreshes -gt 0) {
            $violations.Add("$($report.label): warm repeat '$($queries[$i])' still waited on icons or repainted them")
        }
    }
}

if ($Compare) {
    $a = $reports[0]
    $b = $reports[1]
    $extractA = ($a.rows | Measure-Object -Property extractions -Sum).Sum
    $extractB = ($b.rows | Measure-Object -Property extractions -Sum).Sum
    $awaitedA = ($a.rows | Measure-Object -Property awaitedLoads -Sum).Sum
    $awaitedB = ($b.rows | Measure-Object -Property awaitedLoads -Sum).Sum
    Write-Host ''
    Write-Host 'side by side (build minus compare)'
    Write-Host ("   total shell extractions: {0} vs {1}" -f $extractA, $extractB)
    Write-Host ("   awaited icon loads:      {0} vs {1}" -f $awaitedA, $awaitedB)
    Write-Host ("   total image paint ms:    {0} vs {1} ({2:+0.00;-0.00;0.00} ms)" -f `
        $a.imageMsTotal, $b.imageMsTotal, ($a.imageMsTotal - $b.imageMsTotal))
    Write-Host ("   p95 16-icon ms:          {0} vs {1}" -f $a.full16P95Ms, $b.full16P95Ms)
    Write-Host ("   upload-burst frames:     {0} vs {1}" -f $a.uploadBursts, $b.uploadBursts)
}

Write-Host ''
Write-Host "samples kept under: $OutDir"
if ($violations.Count -gt 0) {
    foreach ($violation in $violations) { Write-Host "FAIL: $violation" }
    throw "icon display smoke failed with $($violations.Count) violation(s)"
}
Write-Host 'PASS: icon display budgets held.'
