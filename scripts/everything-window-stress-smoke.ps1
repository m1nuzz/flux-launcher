param(
    [Parameter(Mandatory = $true)][string]$Executable,
    [int]$Rounds = 3,
    [int]$WaitMs = 950,
    [double]$MaxGrowthMbAfterWarmup = 40.0,
    [string]$ReportFile = ''
)

# Stress the Everything window cache with many distinct 2-character bases across
# several eviction cycles, sampling launcher private/working memory at every
# step. Fails when memory keeps growing after the cache has warmed up, which
# catches allocator churn or an accidentally unbounded window cache.
$ErrorActionPreference = 'Stop'

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Threading;
public static class WindowStressPoster {
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hWnd, uint Msg, UIntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr arg);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint pid);
    [DllImport("user32.dll")] public static extern uint MapVirtualKey(uint vk, uint mapType);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    public delegate bool EnumProc(IntPtr hWnd, IntPtr arg);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    public static void Show(IntPtr h) { SendMessage(h, 0x0312, IntPtr.Zero, IntPtr.Zero); }
    public static IntPtr FindByPid(uint pid) {
        IntPtr best = IntPtr.Zero; long area = 0;
        EnumWindows(delegate(IntPtr w, IntPtr a) {
            uint p; GetWindowThreadProcessId(w, out p);
            if (p == pid) { RECT r; GetWindowRect(w, out r); long s = (long)(r.Right - r.Left) * (r.Bottom - r.Top); if (s > area) { area = s; best = w; } }
            return true;
        }, IntPtr.Zero);
        return best;
    }
    public static void Erase(IntPtr h) {
        uint scan = MapVirtualKey(0x08, 0);
        PostMessage(h, 0x0100, new UIntPtr(0x08), new IntPtr((long)(scan << 16 | 1u)));
        PostMessage(h, 0x0101, new UIntPtr(0x08), new IntPtr((long)((scan << 16) | 1u | 0x40000000u | unchecked((int)0xC0000000u))));
        Thread.Sleep(8);
    }
    public static void TypeChar(IntPtr h, char c) { PostMessage(h, 0x0102, new UIntPtr((uint)c), IntPtr.Zero); }
}
'@

$root = Join-Path $env:TEMP 'flux-window-stress-smoke'
if (Test-Path $root) { Remove-Item -Recurse -Force $root }
New-Item -ItemType Directory -Force -Path (Join-Path $root 'appdata\FluxLauncher') | Out-Null
$realStartMenu = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu'
$scratchStartMenu = Join-Path $root 'appdata\Microsoft\Windows\Start Menu'
if (Test-Path $realStartMenu) {
    New-Item -ItemType Directory -Force -Path (Split-Path $scratchStartMenu) | Out-Null
    New-Item -ItemType Junction -Path $scratchStartMenu -Target $realStartMenu | Out-Null
}
$settingsFile = Join-Path $env:APPDATA 'FluxLauncher\settings.json'
$scratchSettings = Join-Path $root 'appdata\FluxLauncher\settings.json'
if (Test-Path $settingsFile) {
    Copy-Item -Path $settingsFile -Destination $scratchSettings -Force
    $text = Get-Content $scratchSettings -Raw
    $text = $text -replace '"ignore_hotkeys_in_fullscreen":\s*true', '"ignore_hotkeys_in_fullscreen": false'
    $text = $text -replace '"game_mode":\s*true', '"game_mode": false'
    [System.IO.File]::WriteAllText($scratchSettings, $text, (New-Object System.Text.UTF8Encoding($false)))
}

$bases = @(
    're','do','ca','in','ex','se','co','fi','un','ma','pa','win','doc','rep',
    'zip','dll','png','log','txt','pdf','al','br','ch','de','ec','fo'
)

$previousAppData = $env:APPDATA
$env:APPDATA = Join-Path $root 'appdata'
$env:FLUX_DISABLE_SINGLE_INSTANCE = '1'
$env:FLUX_DISABLE_UPDATE_CHECKS = '1'
$env:FLUX_DISABLE_EVERYTHING_PROMPT = '1'
$env:WINDUI_SMOKE_NO_FOREGROUND = '1'
$env:WINDUI_SMOKE_PARK = '1'

$rows = New-Object System.Collections.ArrayList
$process = Start-Process -FilePath $Executable -PassThru
try {
    $handle = [IntPtr]::Zero
    for ($w=0; $w -lt 100 -and $handle -eq [IntPtr]::Zero; $w++) {
        Start-Sleep -Milliseconds 100
        $handle = [WindowStressPoster]::FindByPid([uint32]$process.Id)
    }
    if ($handle -eq [IntPtr]::Zero) { throw 'launcher window never appeared' }
    for ($w=0; $w -lt 30 -and -not [WindowStressPoster]::IsWindowVisible($handle); $w++) { Start-Sleep -Milliseconds 100 }
    if (-not [WindowStressPoster]::IsWindowVisible($handle)) {
        [WindowStressPoster]::Show($handle)
        Start-Sleep -Milliseconds 600
    }
    Start-Sleep -Milliseconds 2000
    for ($k=0; $k -lt 40; $k++) { [WindowStressPoster]::Erase($handle) }
    Start-Sleep -Milliseconds 400
    $process.Refresh()
    $baselineWs = [double]($process.WorkingSet64 / 1MB)
    $baselinePriv = [double]($process.PrivateMemorySize64 / 1MB)
    [void]$rows.Add([pscustomobject]@{ step=0; round=0; base='baseline'; ws_mb=[math]::Round($baselineWs,2); priv_mb=[math]::Round($baselinePriv,2) })

    $step = 0
    for ($r=1; $r -le $Rounds; $r++) {
        foreach ($b in $bases) {
            $step++
            for ($k=0; $k -lt 12; $k++) { [WindowStressPoster]::Erase($handle) }
            foreach ($ch in $b.ToCharArray()) {
                [WindowStressPoster]::TypeChar($handle, $ch)
                Start-Sleep -Milliseconds 80
            }
            Start-Sleep -Milliseconds $WaitMs
            if ($process.HasExited) { throw "launcher exited during stress at step $step" }
            $process.Refresh()
            [void]$rows.Add([pscustomobject]@{
                step = $step; round = $r; base = $b
                ws_mb = [math]::Round([double]($process.WorkingSet64 / 1MB), 2)
                priv_mb = [math]::Round([double]($process.PrivateMemorySize64 / 1MB), 2)
            })
        }
    }
} finally {
    Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
    $env:APPDATA = $previousAppData
    Remove-Item Env:FLUX_DISABLE_SINGLE_INSTANCE -ErrorAction SilentlyContinue
    Remove-Item Env:FLUX_DISABLE_UPDATE_CHECKS -ErrorAction SilentlyContinue
    Remove-Item Env:FLUX_DISABLE_EVERYTHING_PROMPT -ErrorAction SilentlyContinue
    Remove-Item Env:WINDUI_SMOKE_NO_FOREGROUND -ErrorAction SilentlyContinue
    Remove-Item Env:WINDUI_SMOKE_PARK -ErrorAction SilentlyContinue
}

# The first full round warms allocator caches to the 2-window high-water mark.
# Growth after that point indicates a leak or unbounded retention.
$warmupEnd = $bases.Count
$warmup = @($rows | Where-Object { $_.step -ge 1 -and $_.step -le $warmupEnd })
$after = @($rows | Where-Object { $_.step -gt $warmupEnd })
$warmupWs = ($warmup | Measure-Object -Property ws_mb -Maximum).Maximum
$finalWs = $after[-1].ws_mb
$finalPriv = $after[-1].priv_mb
$maxWs = ($rows | Measure-Object -Property ws_mb -Maximum).Maximum
$growthAfterWarmup = [math]::Round($finalWs - $warmupWs, 2)
$growthFromBaseline = [math]::Round($maxWs - $baselineWs, 2)

"WINDOW_STRESS baseline_ws_mb=$([math]::Round($baselineWs,2)) warmup_max_ws_mb=$warmupWs final_ws_mb=$finalWs final_priv_mb=$finalPriv"
"WINDOW_STRESS max_ws_mb=$maxWs growth_from_baseline_mb=$growthFromBaseline growth_after_warmup_mb=$growthAfterWarmup limit_mb=$MaxGrowthMbAfterWarmup"

if ($ReportFile) {
    $rows | ConvertTo-Json -Depth 4 | Set-Content -Path $ReportFile -Encoding utf8
    "WINDOW_STRESS report=$ReportFile"
}

if ($growthAfterWarmup -gt $MaxGrowthMbAfterWarmup) {
    throw "Window cache memory grew $growthAfterWarmup MB after warmup (limit $MaxGrowthMbAfterWarmup MB)"
}
'WINDOW_STRESS_OK'
