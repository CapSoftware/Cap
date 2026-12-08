param(
    [string]$BaseExe = "",
    [string]$HeadExe = "",
    [string]$OutDir = "",
    [switch]$CheckOnly
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing

$helperSrc = @'
using System;
using System.Runtime.InteropServices;
using System.Text;

public static class WinMicProbe {
    [DllImport("kernel32.dll")] public static extern void Sleep(uint dwMilliseconds);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr value);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hWnd, out RECT lpRect);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool BringWindowToTop(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern int GetSystemMetrics(int nIndex);

    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }

    public static void InitDpi() {
        try { SetProcessDpiAwarenessContext((IntPtr)(-4)); } catch { }
        try { SetProcessDPIAware(); } catch { }
    }

    public static IntPtr FindMainWindow(int pid) {
        IntPtr best = IntPtr.Zero;
        EnumWindows((hWnd, lParam) => {
            if (!IsWindowVisible(hWnd)) return true;
            uint wpid;
            GetWindowThreadProcessId(hWnd, out wpid);
            if ((int)wpid != pid) return true;
            RECT r;
            if (!GetWindowRect(hWnd, out r)) return true;
            int w = r.Right - r.Left;
            int h = r.Bottom - r.Top;
            if (w >= 260 && w <= 460 && h >= 360 && h <= 560) {
                best = hWnd;
                return false;
            }
            return true;
        }, IntPtr.Zero);
        return best;
    }

    public static int[] GetWindowGeom(IntPtr hWnd) {
        SetForegroundWindow(hWnd);
        BringWindowToTop(hWnd);
        Sleep(400);
        RECT wr, cr;
        GetWindowRect(hWnd, out wr);
        GetClientRect(hWnd, out cr);
        return new int[] {
            wr.Left, wr.Top, wr.Right, wr.Bottom,
            cr.Right - cr.Left, cr.Bottom - cr.Top,
            GetSystemMetrics(0), GetSystemMetrics(1)
        };
    }
}
'@

Add-Type -TypeDefinition $helperSrc
[WinMicProbe]::InitDpi()

if ($CheckOnly) {
    $tbmp = New-Object System.Drawing.Bitmap(16, 16)
    $tbmp.Dispose()
    Write-Host "PREFLIGHT_OK"
    exit 0
}

$BasePath = (Resolve-Path $BaseExe).Path
$HeadPath = (Resolve-Path $HeadExe).Path
New-Item -ItemType Directory -Force -Path $OutDir, "$OutDir\logs" | Out-Null
$Out = (Resolve-Path $OutDir).Path

function Capture-Win {
    param([IntPtr]$hWnd, [string]$OutPng)
    $g = [WinMicProbe]::GetWindowGeom($hWnd)
    $wl = $g[0]; $wt = $g[1]; $wr = $g[2]; $wb = $g[3]
    $cw = $g[4]; $ch = $g[5]; $sw = $g[6]; $sh = $g[7]
    $x1 = [Math]::Max(0, $wl); $y1 = [Math]::Max(0, $wt)
    $x2 = [Math]::Min($sw, $wr); $y2 = [Math]::Min($sh, $wb)
    $w = [Math]::Max(1, $x2 - $x1); $h = [Math]::Max(1, $y2 - $y1)

    $bmp = New-Object System.Drawing.Bitmap($w, $h)
    $gfx = [System.Drawing.Graphics]::FromImage($bmp)
    $gfx.CopyFromScreen($x1, $y1, 0, 0, (New-Object System.Drawing.Size($w, $h)))
    $gfx.Dispose()
    $bmp.Save($OutPng, [System.Drawing.Imaging.ImageFormat]::Png)

    $borderX = [Math]::Max(0, [int]((($wr - $wl) - $cw) / 2))
    $borderBottom = [Math]::Max(0, ($wb - $wt) - $ch - $borderX)
    $cxL = [Math]::Min($w - 1, $borderX + 2)
    $cxR = [Math]::Max(0, $w - $borderX - 3)
    $cyB = [Math]::Max(0, $h - $borderBottom - 3)
    $cyMid = [Math]::Max(0, $h - $borderBottom - 24)
    $bl = $bmp.GetPixel($cxL, $cyB)
    $br = $bmp.GetPixel($cxR, $cyB)
    $refC = $bmp.GetPixel([Math]::Min($w - 1, $borderX + 30), $cyMid)
    $bmp.Dispose()

    return "win=$($wr-$wl)x$($wb-$wt) client=${cw}x${ch} bl=($($bl.R),$($bl.G),$($bl.B)) br=($($br.R),$($br.G),$($br.B)) inner=($($refC.R),$($refC.G),$($refC.B))"
}

$Report = Join-Path $Out "mic-warning-win-report.txt"
Set-Content -Path $Report -Value "base=e58468961c96371c50f961e44b19a33c8a3a189d head=bd3813f5faf001266c8735fff2ac9b6a5d6e67b4`n| case | metrics | file |`n|---|---|---|" -Encoding UTF8

function Capture-MicWarning {
    param(
        [string]$Exe,
        [string]$Theme,
        [string]$Tag,
        [string]$OutPng
    )
    $prof = Join-Path $Out "prof-$Tag"
    New-Item -ItemType Directory -Force -Path "$prof\data", "$prof\recordings", "$prof\logs" | Out-Null
    $storeJson = "{`"general_settings`":{`"hasCompletedStartup`":true,`"hasCompletedOnboarding`":true,`"enableNotifications`":false,`"enableTelemetry`":false,`"recordingCountdown`":0,`"theme`":`"$Theme`",`"uiLanguage`":`"en`"}}"
    Set-Content -Path "$prof\data\store" -Value $storeJson -Encoding UTF8

    $env:CAP_GPUI_APP_DATA_DIR = "$prof\data"
    $env:CAP_GPUI_TAURI_STORE = "$prof\data\store"
    $env:CAP_GPUI_RECORDINGS_DIR = "$prof\recordings"
    $env:CAP_GPUI_LOG_DIR = "$prof\logs"
    $env:CAP_GPUI_AUTO_NO_MIC = "1"
    $env:CAP_GPUI_NO_TRAY = "1"
    $env:CAP_GPUI_LOCALE = "en"
    $env:CAP_GPUI_AUTO_RECORD = "studio:10"
    $env:CAP_GPUI_AUTO_RECORD_DELAY = "2"
    $env:RUST_LOG = "cap_gpui=info"

    $outLog = Join-Path $Out "logs\$Tag.out.log"
    $errLog = Join-Path $Out "logs\$Tag.err.log"
    $p = Start-Process -FilePath $Exe -RedirectStandardOutput $outLog -RedirectStandardError $errLog -PassThru
    try {
        $h = [IntPtr]::Zero
        for ($i = 0; $i -lt 150; $i++) {
            if ($p.HasExited) { throw "cap-gpui exited prematurely for $Tag" }
            $h = [WinMicProbe]::FindMainWindow($p.Id)
            if ($h -ne [IntPtr]::Zero) { break }
            Start-Sleep -Milliseconds 100
        }
        if ($h -eq [IntPtr]::Zero) { throw "MainWindow did not appear for $Tag" }
        Start-Sleep -Milliseconds 4200

        $metrics = Capture-Win -hWnd $h -OutPng $OutPng
        $row = "| $Tag | $metrics | $(Split-Path $OutPng -Leaf) |"
        Write-Host $row
        Add-Content -Path $Report -Value $row -Encoding UTF8
    } finally {
        if ($p -and -not $p.HasExited) { try { $p.Kill() } catch {} }
        Start-Sleep -Milliseconds 400
    }
}

Capture-MicWarning -Exe $BasePath -Theme "light" -Tag "mic-warning-win-base-light" -OutPng (Join-Path $Out "mic-warning-win-base-light.png")
Capture-MicWarning -Exe $HeadPath -Theme "light" -Tag "mic-warning-win-head-light" -OutPng (Join-Path $Out "mic-warning-win-head-light.png")
Capture-MicWarning -Exe $BasePath -Theme "dark"  -Tag "mic-warning-win-base-dark"  -OutPng (Join-Path $Out "mic-warning-win-base-dark.png")
Capture-MicWarning -Exe $HeadPath -Theme "dark"  -Tag "mic-warning-win-head-dark"  -OutPng (Join-Path $Out "mic-warning-win-head-dark.png")

Get-Content $Report
