param(
    [string]$BaseExe = "",
    [string]$HeadExe = "",
    [string]$OutDir = "",
    [switch]$CheckOnly
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing

$winHelperSrc = @'
using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
using System.Text;

public static class WinLibProbe {
    [DllImport("kernel32.dll")] public static extern void Sleep(uint dwMilliseconds);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr value);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr hWnd, StringBuilder lpString, int nMaxCount);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hWnd, out RECT lpRect);
    [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr hWnd, int X, int Y, int nWidth, int nHeight, bool bRepaint);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool BringWindowToTop(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern int GetSystemMetrics(int nIndex);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr hWnd);

    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }

    public static void InitDpi() {
        try { SetProcessDpiAwarenessContext((IntPtr)(-4)); } catch { }
        try { SetProcessDPIAware(); } catch { }
    }

    public static IntPtr FindLibraryWindow(int pid) {
        IntPtr exact = IntPtr.Zero;
        IntPtr fallback = IntPtr.Zero;
        int bestArea = 0;
        EnumWindows((hWnd, lParam) => {
            if (!IsWindowVisible(hWnd)) return true;
            uint wpid;
            GetWindowThreadProcessId(hWnd, out wpid);
            if ((int)wpid != pid) return true;
            RECT r;
            if (!GetWindowRect(hWnd, out r)) return true;
            int w = r.Right - r.Left;
            int h = r.Bottom - r.Top;
            if (w < 450 || h < 300) return true;
            var sb = new StringBuilder(256);
            GetWindowText(hWnd, sb, sb.Capacity);
            string title = sb.ToString();
            if (title.Contains("Cap Library")) {
                exact = hWnd;
                return false;
            }
            int area = w * h;
            if (area > bestArea) {
                bestArea = area;
                fallback = hWnd;
            }
            return true;
        }, IntPtr.Zero);
        return exact != IntPtr.Zero ? exact : fallback;
    }

    public static string ResizeToClient(IntPtr hWnd, int targetClientW, int targetClientH, int posX, int posY) {
        for (int attempt = 0; attempt < 3; attempt++) {
            RECT wr, cr;
            GetWindowRect(hWnd, out wr);
            GetClientRect(hWnd, out cr);
            int curWinW = wr.Right - wr.Left;
            int curWinH = wr.Bottom - wr.Top;
            int curCliW = cr.Right - cr.Left;
            int curCliH = cr.Bottom - cr.Top;
            int borderW = curWinW - curCliW;
            int borderH = curWinH - curCliH;
            int newWinW = targetClientW + borderW;
            int newWinH = targetClientH + borderH;
            MoveWindow(hWnd, posX, posY, newWinW, newWinH, true);
            SetWindowPos(hWnd, IntPtr.Zero, posX, posY, newWinW, newWinH, 0x0040);
            Sleep(350);
            GetClientRect(hWnd, out cr);
            if ((cr.Right - cr.Left) == targetClientW && (cr.Bottom - cr.Top) == targetClientH) {
                break;
            }
        }
        RECT fwr, fcr;
        GetWindowRect(hWnd, out fwr);
        GetClientRect(hWnd, out fcr);
        uint dpi = 96;
        try { dpi = GetDpiForWindow(hWnd); } catch { }
        return string.Format("win={0}x{1} client={2}x{3} dpi={4}",
            fwr.Right - fwr.Left, fwr.Bottom - fwr.Top,
            fcr.Right - fcr.Left, fcr.Bottom - fcr.Top, dpi);
    }

    public static string CaptureAndMeasure(IntPtr hWnd, string outPng) {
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

        int sidebarX = -1;
        int tileCols = 0;

        using (var bmp = new Bitmap(w, h)) {
            using (var g = Graphics.FromImage(bmp)) {
                g.CopyFromScreen(x1, y1, 0, 0, new Size(w, h));
            }
            bmp.Save(outPng, ImageFormat.Png);

            int borderLeft = ((wr.Right - wr.Left) - (cr.Right - cr.Left)) / 2;
            int searchMin = Math.Max(2, borderLeft + 215);
            int searchMax = Math.Min(w - 3, borderLeft + 265);
            int yMin = (int)(h * 0.40);
            int yMax = (int)(h * 0.85);
            double bestScore = -1;
            for (int x = searchMin; x <= searchMax; x++) {
                double score = 0;
                for (int y = yMin; y < yMax; y += 2) {
                    Color c = bmp.GetPixel(x, y);
                    Color p = bmp.GetPixel(x - 1, y);
                    Color n = bmp.GetPixel(x + 1, y);
                    score += Math.Abs(c.R - p.R) + Math.Abs(c.G - p.G) + Math.Abs(c.B - p.B);
                    score += Math.Abs(n.R - c.R) + Math.Abs(n.G - c.G) + Math.Abs(n.B - c.B);
                }
                if (score > bestScore) {
                    bestScore = score;
                    sidebarX = x - borderLeft;
                }
            }

            // Count saturated tile columns across the first tile row (y between 110 and 220).
            int contentStart = Math.Min(w - 1, borderLeft + 255);
            int maxRuns = 0;
            for (int y = Math.Min(h - 1, 120); y < Math.Min(h - 1, 230); y += 10) {
                int runs = 0;
                int runLen = 0;
                for (int x = contentStart; x < w - 10; x++) {
                    Color c = bmp.GetPixel(x, y);
                    int sat = Math.Max(c.R, Math.Max(c.G, c.B)) - Math.Min(c.R, Math.Min(c.G, c.B));
                    if (sat >= 45) {
                        runLen++;
                    } else {
                        if (runLen >= 80) runs++;
                        runLen = 0;
                    }
                }
                if (runLen >= 80) runs++;
                if (runs > maxRuns) maxRuns = runs;
            }
            tileCols = maxRuns;
        }

        uint dpi = 96;
        try { dpi = GetDpiForWindow(hWnd); } catch { }
        return string.Format("screen={0}x{1} win={2}x{3} client={4}x{5} dpi={6} sidebar={7}px tile_cols={8}",
            sw, sh, wr.Right - wr.Left, wr.Bottom - wr.Top,
            cr.Right - cr.Left, cr.Bottom - cr.Top, dpi, sidebarX, tileCols);
    }
}
'@

$refs = @(
    [System.Drawing.Bitmap].Assembly.Location,
    [System.Drawing.Color].Assembly.Location
) | Select-Object -Unique
Add-Type -TypeDefinition $winHelperSrc -ReferencedAssemblies $refs
[WinLibProbe]::InitDpi()

if ($CheckOnly) {
    Write-Host "PREFLIGHT_OK"
    exit 0
}

$BasePath = (Resolve-Path $BaseExe).Path
$HeadPath = (Resolve-Path $HeadExe).Path
New-Item -ItemType Directory -Force -Path $OutDir, "$OutDir\logs", "$OutDir\seed-images" | Out-Null
$Out = (Resolve-Path $OutDir).Path
$SeedDir = Join-Path $Out "seed-images"

$palettes = @(
    @("shot_01_coral.png",   232, 74,  95,  255, 132, 124),
    @("shot_02_teal.png",    18,  148, 144, 72,  202, 228),
    @("shot_03_indigo.png",  67,  56,  202, 129, 140, 248),
    @("shot_04_amber.png",   217, 119, 6,   251, 191, 36),
    @("shot_05_emerald.png", 5,   150, 105, 52,  211, 153),
    @("shot_06_magenta.png", 190, 24,  93,  244, 114, 182)
)
foreach ($p in $palettes) {
    $bmp = New-Object System.Drawing.Bitmap(640, 400)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $c1 = [System.Drawing.Color]::FromArgb($p[1], $p[2], $p[3])
    $c2 = [System.Drawing.Color]::FromArgb($p[4], $p[5], $p[6])
    $brush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
        (New-Object System.Drawing.Rectangle(0, 0, 640, 400)), $c1, $c2, 90.0
    )
    $g.FillRectangle($brush, 0, 0, 640, 400)
    $innerColor = [System.Drawing.Color]::FromArgb(60, 255, 255, 255)
    $innerBrush = New-Object System.Drawing.SolidBrush($innerColor)
    $g.FillRectangle($innerBrush, 48, 40, 544, 320)
    $innerBrush.Dispose()
    $brush.Dispose()
    $g.Dispose()
    $bmp.Save((Join-Path $SeedDir $p[0]), [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
}

$Report = Join-Path $Out "s2-s3-win-report.txt"
Set-Content -Path $Report -Value "base=54e7511f57dc3e858607556cf7299006403c737c head=c939bae17a5a3112cdae01b441b3355e29360bee`n| capture | metrics | file |`n|---|---|---|" -Encoding UTF8

function Capture-WinLibrary {
    param(
        [string]$Exe,
        [string]$Theme,
        [string]$Locale,
        [int]$TargetClientW,
        [int]$TargetClientH,
        [string]$OutPng,
        [string]$Tag
    )
    $prof = Join-Path $Out "prof-$Tag"
    New-Item -ItemType Directory -Force -Path "$prof\data", "$prof\recordings", "$prof\logs" | Out-Null
    $storeJson = "{`"general_settings`":{`"hasCompletedStartup`":true,`"hasCompletedOnboarding`":true,`"enableNotifications`":false,`"enableTelemetry`":false,`"recordingCountdown`":0,`"theme`":`"$Theme`",`"uiLanguage`":`"$Locale`"},`"libraryWindow`":{`"layout`":`"magazine`"}}"
    Set-Content -Path "$prof\data\store" -Value $storeJson -Encoding UTF8

    $env:CAP_GPUI_APP_DATA_DIR = "$prof\data"
    $env:CAP_GPUI_TAURI_STORE = "$prof\data\store"
    $env:CAP_GPUI_RECORDINGS_DIR = "$prof\recordings"
    $env:CAP_GPUI_LOG_DIR = "$prof\logs"
    $env:CAP_GPUI_AUTO_NO_MIC = "1"
    $env:CAP_GPUI_NO_TRAY = "1"
    $env:CAP_GPUI_LOCALE = $Locale
    $env:CAP_GPUI_AUTO_LIBRARY = "screenshots"
    $env:CAP_GPUI_LIBRARY_LAYOUT = "magazine"
    $env:CAP_GPUI_LIBRARY_SEED = "42"
    $env:CAP_GPUI_LIBRARY_SEED_IMAGES = $SeedDir
    $env:RUST_LOG = "cap_gpui=info"

    $outLog = Join-Path $Out "logs\$Tag.out.log"
    $errLog = Join-Path $Out "logs\$Tag.err.log"
    $p = Start-Process -FilePath $Exe -RedirectStandardOutput $outLog -RedirectStandardError $errLog -PassThru
    try {
        $h = [IntPtr]::Zero
        for ($i = 0; $i -lt 150; $i++) {
            if ($p.HasExited) { throw "cap-gpui exited prematurely for $Tag" }
            $h = [WinLibProbe]::FindLibraryWindow($p.Id)
            if ($h -ne [IntPtr]::Zero) { break }
            Start-Sleep -Milliseconds 100
        }
        if ($h -eq [IntPtr]::Zero) { throw "Cap Library window did not appear for $Tag" }
        Start-Sleep -Milliseconds 1800

        $sw = [WinLibProbe]::GetSystemMetrics(0)
        $sh = [WinLibProbe]::GetSystemMetrics(1)
        if ($TargetClientW -gt 0) {
            $ch = [Math]::Min($TargetClientH, $sh - 80)
            $resizeInfo = [WinLibProbe]::ResizeToClient($h, $TargetClientW, $ch, 20, 20)
            Write-Host "RESIZE $Tag => $resizeInfo"
            Start-Sleep -Milliseconds 1400
        } else {
            $cw = [Math]::Min(1000, $sw - 40)
            $ch = [Math]::Min(700, $sh - 60)
            $resizeInfo = [WinLibProbe]::ResizeToClient($h, $cw, $ch, 12, 12)
            Write-Host "FIT $Tag => $resizeInfo"
            Start-Sleep -Milliseconds 1200
        }

        $metrics = [WinLibProbe]::CaptureAndMeasure($h, $OutPng)
        $row = "| $Tag | $metrics | $(Split-Path $OutPng -Leaf) |"
        Write-Host $row
        Add-Content -Path $Report -Value $row -Encoding UTF8
    } finally {
        if ($p -and -not $p.HasExited) { try { $p.Kill() } catch {} }
        Start-Sleep -Milliseconds 500
    }
}

Capture-WinLibrary -Exe $BasePath -Theme "light" -Locale "en" -TargetClientW 720 -TargetClientH 700 -OutPng (Join-Path $Out "s3-win-minwidth-base.png") -Tag "s3-win-minwidth-base"
Capture-WinLibrary -Exe $HeadPath -Theme "light" -Locale "en" -TargetClientW 720 -TargetClientH 700 -OutPng (Join-Path $Out "s3-win-minwidth-head.png") -Tag "s3-win-minwidth-head"
Capture-WinLibrary -Exe $HeadPath -Theme "light" -Locale "es" -TargetClientW 0   -TargetClientH 0   -OutPng (Join-Path $Out "s3-win-es-light.png")      -Tag "s3-win-es-light"
Capture-WinLibrary -Exe $HeadPath -Theme "dark"  -Locale "es" -TargetClientW 0   -TargetClientH 0   -OutPng (Join-Path $Out "s3-win-es-dark.png")       -Tag "s3-win-es-dark"

Write-Host ""
Get-Content $Report
Get-ChildItem $Out
