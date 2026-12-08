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
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
using System.Text;

public static class WinMicProbe {
    [DllImport("kernel32.dll")] public static extern void Sleep(uint dwMilliseconds);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr value);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr hWnd, StringBuilder lpString, int nMaxCount);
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

    public static string CaptureWindow(IntPtr hWnd, string outPng) {
        SetForegroundWindow(hWnd);
        BringWindowToTop(hWnd);
        Sleep(400);

        RECT wr, cr;
        GetWindowRect(hWnd, out wr);
        GetClientRect(hWnd, out cr);
        int sw = GetSystemMetrics(0);
        int sh = GetSystemMetrics(1);
        int x1 = Math.Max(0, wr.Left);
        int y1 = Math.Max(0, wr.Top);
        int x2 = Math.Min(sw, wr.Right);
        int y2 = Math.Min(sh, wr.Bottom);
        int w = Math.Max(1, x2 - x1);
        int h = Math.Max(1, y2 - y1);

        int borderX = Math.Max(0, ((wr.Right - wr.Left) - (cr.Right - cr.Left)) / 2);
        int borderBottom = Math.Max(0, (wr.Bottom - wr.Top) - (cr.Bottom - cr.Top) - borderX);
        string cornerInfo = "";
        using (var bmp = new Bitmap(w, h)) {
            using (var g = Graphics.FromImage(bmp)) {
                g.CopyFromScreen(x1, y1, 0, 0, new Size(w, h));
            }
            bmp.Save(outPng, ImageFormat.Png);

            int cxL = Math.Min(w - 1, borderX + 2);
            int cxR = Math.Max(0, w - borderX - 3);
            int cyB = Math.Max(0, h - borderBottom - 3);
            int cyMid = Math.Max(0, h - borderBottom - 24);
            Color bl = bmp.GetPixel(cxL, cyB);
            Color br = bmp.GetPixel(cxR, cyB);
            Color refC = bmp.GetPixel(Math.Min(w - 1, borderX + 30), cyMid);
            cornerInfo = string.Format("bl=({0},{1},{2}) br=({3},{4},{5}) inner=({6},{7},{8})",
                bl.R, bl.G, bl.B, br.R, br.G, br.B, refC.R, refC.G, refC.B);
        }

        return string.Format("win={0}x{1} client={2}x{3} {4}",
            wr.Right - wr.Left, wr.Bottom - wr.Top,
            cr.Right - cr.Left, cr.Bottom - cr.Top, cornerInfo);
    }
}
'@

$refs = @(
    [System.Drawing.Bitmap].Assembly.Location,
    [System.Drawing.Color].Assembly.Location
) | Select-Object -Unique
Add-Type -TypeDefinition $helperSrc -ReferencedAssemblies $refs
[WinMicProbe]::InitDpi()

if ($CheckOnly) {
    Write-Host "PREFLIGHT_OK"
    exit 0
}

$BasePath = (Resolve-Path $BaseExe).Path
$HeadPath = (Resolve-Path $HeadExe).Path
New-Item -ItemType Directory -Force -Path $OutDir, "$OutDir\logs" | Out-Null
$Out = (Resolve-Path $OutDir).Path

$Report = Join-Path $Out "mic-warning-win-report.txt"
Set-Content -Path $Report -Value "base=e58468961c head=bd3813f5fa`n| case | metrics | file |`n|---|---|---|" -Encoding UTF8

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

        $metrics = [WinMicProbe]::CaptureWindow($h, $OutPng)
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
