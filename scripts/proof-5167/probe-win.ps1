param(
    [string]$HeadExe = "",
    [string]$OutDir = "",
    [switch]$CheckOnly
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing

$winHelperSrc = @'
using System;
using System.Runtime.InteropServices;
using System.Text;

public static class WinLib5167Probe {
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
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);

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
            int borderW = (wr.Right - wr.Left) - (cr.Right - cr.Left);
            int borderH = (wr.Bottom - wr.Top) - (cr.Bottom - cr.Top);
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

    public static int[] GetWindowGeom(IntPtr hWnd) {
        SetForegroundWindow(hWnd);
        BringWindowToTop(hWnd);
        SetCursorPos(5, 5);
        Sleep(400);
        RECT wr, cr;
        GetWindowRect(hWnd, out wr);
        GetClientRect(hWnd, out cr);
        uint dpi = 96;
        try { dpi = GetDpiForWindow(hWnd); } catch { }
        return new int[] {
            wr.Left, wr.Top, wr.Right, wr.Bottom,
            cr.Right - cr.Left, cr.Bottom - cr.Top,
            GetSystemMetrics(0), GetSystemMetrics(1), (int)dpi
        };
    }
}
'@

Add-Type -TypeDefinition $winHelperSrc
[WinLib5167Probe]::InitDpi()

if ($CheckOnly) {
    $tbmp = New-Object System.Drawing.Bitmap(16, 16)
    $tbmp.Dispose()
    Write-Host "PREFLIGHT_OK"
    exit 0
}

$HeadPath = (Resolve-Path $HeadExe).Path
New-Item -ItemType Directory -Force -Path $OutDir, "$OutDir\logs", "$OutDir\seed-images" | Out-Null
$Out = (Resolve-Path $OutDir).Path
$SeedDir = Join-Path $Out "seed-images"

function Save-GradientImage {
    param(
        [string]$Path,
        [int]$W,
        [int]$H,
        [int[]]$C1,
        [int[]]$C2,
        [System.Drawing.Imaging.ImageFormat]$Format
    )
    $bmp = New-Object System.Drawing.Bitmap($W, $H)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $col1 = [System.Drawing.Color]::FromArgb($C1[0], $C1[1], $C1[2])
    $col2 = [System.Drawing.Color]::FromArgb($C2[0], $C2[1], $C2[2])
    $brush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
        (New-Object System.Drawing.Rectangle(0, 0, $W, $H)), $col1, $col2, 90.0
    )
    $g.FillRectangle($brush, 0, 0, $W, $H)
    $innerBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(65, 255, 255, 255))
    $padX = [int]($W / 14)
    $padY = [int]($H / 10)
    $g.FillRectangle($innerBrush, $padX, $padY, $W - 2 * $padX, $H - 2 * $padY)
    $innerBrush.Dispose()
    $brush.Dispose()
    $g.Dispose()
    $bmp.Save($Path, $Format)
    $bmp.Dispose()
}

Save-GradientImage -Path (Join-Path $SeedDir "01_coral.png") -W 640 -H 400 -C1 @(232, 74, 95) -C2 @(255, 132, 124) -Format ([System.Drawing.Imaging.ImageFormat]::Png)

function Seed-RecordingsDir {
    param([string]$RecDir)
    $studioDir = Join-Path $RecDir "Studio Demo.cap"
    $studioShots = Join-Path $studioDir "screenshots"
    New-Item -ItemType Directory -Force -Path $studioShots | Out-Null
    $studioMeta = '{"pretty_name":"Studio Demo","sharing":null,"segments":[{"display":{"path":"content/segments/segment-0/display.mp4","fps":30}}]}'
    [System.IO.File]::WriteAllText((Join-Path $studioDir "recording-meta.json"), $studioMeta, (New-Object System.Text.UTF8Encoding($false)))
    Save-GradientImage -Path (Join-Path $studioShots "display.jpg") -W 640 -H 360 -C1 @(67, 56, 202) -C2 @(129, 140, 248) -Format ([System.Drawing.Imaging.ImageFormat]::Jpeg)
    $tStudio = [DateTime]::new(2026, 6, 15, 14, 30, 0, [DateTimeKind]::Utc)
    [System.IO.Directory]::SetCreationTimeUtc($studioDir, $tStudio)
    [System.IO.Directory]::SetLastWriteTimeUtc($studioDir, $tStudio)

    $instantDir = Join-Path $RecDir "Instant Demo.cap"
    $instantShots = Join-Path $instantDir "screenshots"
    New-Item -ItemType Directory -Force -Path $instantShots | Out-Null
    $instantMeta = '{"pretty_name":"Instant Demo","sharing":null,"fps":30,"sample_rate":48000}'
    [System.IO.File]::WriteAllText((Join-Path $instantDir "recording-meta.json"), $instantMeta, (New-Object System.Text.UTF8Encoding($false)))
    Save-GradientImage -Path (Join-Path $instantShots "display.jpg") -W 640 -H 360 -C1 @(13, 148, 136) -C2 @(52, 211, 153) -Format ([System.Drawing.Imaging.ImageFormat]::Jpeg)
    $tInstant = [DateTime]::new(2026, 6, 15, 13, 30, 0, [DateTimeKind]::Utc)
    [System.IO.Directory]::SetCreationTimeUtc($instantDir, $tInstant)
    [System.IO.Directory]::SetLastWriteTimeUtc($instantDir, $tInstant)
}

function Capture-Window {
    param([IntPtr]$hWnd, [string]$OutPng)
    $g = [WinLib5167Probe]::GetWindowGeom($hWnd)
    $wl = $g[0]; $wt = $g[1]; $wr = $g[2]; $wb = $g[3]
    $cw = $g[4]; $ch = $g[5]; $sw = $g[6]; $sh = $g[7]; $dpi = $g[8]
    $x1 = [Math]::Max(0, $wl); $y1 = [Math]::Max(0, $wt)
    $x2 = [Math]::Min($sw, $wr); $y2 = [Math]::Min($sh, $wb)
    $w = [Math]::Max(1, $x2 - $x1); $h = [Math]::Max(1, $y2 - $y1)

    $bmp = New-Object System.Drawing.Bitmap($w, $h)
    $gfx = [System.Drawing.Graphics]::FromImage($bmp)
    $gfx.CopyFromScreen($x1, $y1, 0, 0, (New-Object System.Drawing.Size($w, $h)))
    $gfx.Dispose()
    $bmp.Save($OutPng, [System.Drawing.Imaging.ImageFormat]::Png)

    $vivid = 0
    for ($y = 40; $y -lt ($h - 20); $y += 8) {
        for ($x = 240; $x -lt ($w - 20); $x += 8) {
            $c = $bmp.GetPixel($x, $y)
            $mx = [Math]::Max([int]$c.R, [Math]::Max([int]$c.G, [int]$c.B))
            $mn = [Math]::Min([int]$c.R, [Math]::Min([int]$c.G, [int]$c.B))
            if (($mx - $mn) -ge 40) { $vivid++ }
        }
    }
    $bmp.Dispose()
    return "screen=${sw}x${sh} win=$($wr-$wl)x$($wb-$wt) client=${cw}x${ch} dpi=${dpi} vivid_samples=${vivid}"
}

$Report = Join-Path $Out "win-5167-report.txt"
Set-Content -Path $Report -Value "PR #5167 Windows Real-App Proof`nhead=f1dd91034eab5d0dcc56f028a2a66989a473a328`n| capture | metrics | file |`n|---|---|---|" -Encoding UTF8

function Capture-WinRecordings {
    param([string]$Layout, [string]$OutPng, [string]$Tag)
    $prof = Join-Path $Out "prof-$Tag"
    New-Item -ItemType Directory -Force -Path "$prof\data", "$prof\recordings", "$prof\logs" | Out-Null
    Seed-RecordingsDir -RecDir "$prof\recordings"
    $storeJson = "{`"general_settings`":{`"hasCompletedStartup`":true,`"hasCompletedOnboarding`":true,`"enableNotifications`":false,`"enableTelemetry`":false,`"recordingCountdown`":0,`"theme`":`"light`",`"uiLanguage`":`"en`"},`"libraryWindow`":{`"layout`":`"$Layout`"}}"
    [System.IO.File]::WriteAllText("$prof\data\store", $storeJson, (New-Object System.Text.UTF8Encoding($false)))

    $env:CAP_GPUI_APP_DATA_DIR = "$prof\data"
    $env:CAP_GPUI_TAURI_STORE = "$prof\data\store"
    $env:CAP_GPUI_RECORDINGS_DIR = "$prof\recordings"
    $env:CAP_GPUI_LOG_DIR = "$prof\logs"
    $env:CAP_GPUI_AUTO_NO_MIC = "1"
    $env:CAP_GPUI_NO_TRAY = "1"
    $env:CAP_GPUI_LOCALE = "en"
    $env:CAP_GPUI_AUTO_LIBRARY = "recordings"
    $env:CAP_GPUI_LIBRARY_LAYOUT = $Layout
    $env:CAP_GPUI_LIBRARY_SEED = "2"
    $env:CAP_GPUI_LIBRARY_SEED_IMAGES = $SeedDir
    $env:RUST_LOG = "cap_gpui=info"

    $outLog = Join-Path $Out "logs\$Tag.out.log"
    $errLog = Join-Path $Out "logs\$Tag.err.log"
    $p = Start-Process -FilePath $HeadPath -RedirectStandardOutput $outLog -RedirectStandardError $errLog -PassThru
    try {
        $h = [IntPtr]::Zero
        for ($i = 0; $i -lt 180; $i++) {
            if ($p.HasExited) { throw "cap-gpui exited prematurely for $Tag (exit=$($p.ExitCode))" }
            $h = [WinLib5167Probe]::FindLibraryWindow($p.Id)
            if ($h -ne [IntPtr]::Zero) { break }
            Start-Sleep -Milliseconds 100
        }
        if ($h -eq [IntPtr]::Zero) { throw "Cap Library window did not appear for $Tag" }
        Start-Sleep -Milliseconds 2200

        $sw = [WinLib5167Probe]::GetSystemMetrics(0)
        $sh = [WinLib5167Probe]::GetSystemMetrics(1)
        $cw = [Math]::Min(1000, $sw - 40)
        $ch = [Math]::Min(700, $sh - 60)
        $resizeInfo = [WinLib5167Probe]::ResizeToClient($h, $cw, $ch, 12, 12)
        Write-Host "FIT $Tag => $resizeInfo"
        Start-Sleep -Milliseconds 1400

        $metrics = Capture-Window -hWnd $h -OutPng $OutPng
        $row = "| $Tag | $metrics | $(Split-Path $OutPng -Leaf) |"
        Write-Host $row
        Add-Content -Path $Report -Value $row -Encoding UTF8
    } finally {
        if ($p -and -not $p.HasExited) { try { $p.Kill() } catch {} }
        Start-Sleep -Milliseconds 500
    }
}

Capture-WinRecordings -Layout "magazine" -OutPng (Join-Path $Out "win-rec-tile-head.png") -Tag "win-rec-tile-head"
Capture-WinRecordings -Layout "list"     -OutPng (Join-Path $Out "win-rec-list-head.png") -Tag "win-rec-list-head"

Write-Host ""
Get-Content $Report
Get-ChildItem $Out
