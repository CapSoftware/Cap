param(
    [Parameter(Mandatory = $true)][string]$BaseExe,
    [Parameter(Mandatory = $true)][string]$HeadExe,
    [Parameter(Mandatory = $true)][string]$OutDir
)

$ErrorActionPreference = "Stop"
$BaseBin = (Resolve-Path $BaseExe).Path
$HeadBin = (Resolve-Path $HeadExe).Path
New-Item -ItemType Directory -Force -Path "$OutDir\logs", "$OutDir\tools" | Out-Null
$Out = (Resolve-Path $OutDir).Path

Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public static class WinR4 {
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hWnd, out RECT lpRect);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr hWnd, ref POINT lpPoint);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr hWnd, StringBuilder lpString, int nMaxCount);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint dwFlags, uint dx, uint dy, uint dwData, UIntPtr dwExtraInfo);
    [DllImport("user32.dll")] public static extern uint SendInput(uint nInputs, INPUT[] pInputs, int cbSize);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern bool SystemParametersInfoW(uint uiAction, uint uiParam, StringBuilder pvParam, uint fWinIni);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern bool SystemParametersInfoW(uint uiAction, uint uiParam, string pvParam, uint fWinIni);

    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }

    [StructLayout(LayoutKind.Sequential)]
    public struct INPUT {
        public uint type;
        public InputUnion U;
    }

    [StructLayout(LayoutKind.Explicit)]
    public struct InputUnion {
        [FieldOffset(0)] public KEYBDINPUT ki;
        [FieldOffset(0)] public MOUSEINPUT mi;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct MOUSEINPUT {
        public int dx;
        public int dy;
        public uint mouseData;
        public uint dwFlags;
        public uint time;
        public IntPtr dwExtraInfo;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct KEYBDINPUT {
        public ushort wVk;
        public ushort wScan;
        public uint dwFlags;
        public uint time;
        public IntPtr dwExtraInfo;
    }

    public const uint WM_CLOSE = 0x0010;
    public const uint INPUT_KEYBOARD = 1;
    public const uint KEYEVENTF_KEYUP = 0x0002;
    public const uint KEYEVENTF_UNICODE = 0x0004;

    public static string GetTitle(IntPtr hWnd) {
        var sb = new StringBuilder(512);
        GetWindowTextW(hWnd, sb, sb.Capacity);
        return sb.ToString();
    }

    public static IntPtr FindWindowByPid(int pid, string titleMatch, int minW, int minH, int maxW) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((hWnd, lParam) => {
            if (!IsWindowVisible(hWnd)) return true;
            uint wpid; GetWindowThreadProcessId(hWnd, out wpid);
            if ((int)wpid != pid) return true;
            RECT cr;
            if (!GetClientRect(hWnd, out cr)) return true;
            int w = cr.Right - cr.Left;
            int h = cr.Bottom - cr.Top;
            if (w < minW || h < minH) return true;
            if (maxW > 0 && w > maxW) return true;
            string t = GetTitle(hWnd);
            if (!string.IsNullOrEmpty(titleMatch)) {
                if (!t.Equals(titleMatch, StringComparison.OrdinalIgnoreCase)) return true;
            }
            found = hWnd;
            return false;
        }, IntPtr.Zero);
        return found;
    }

    public static int[] GetClientScreenRect(IntPtr hWnd) {
        RECT cr; GetClientRect(hWnd, out cr);
        POINT pt = new POINT { X = 0, Y = 0 };
        ClientToScreen(hWnd, ref pt);
        return new int[] { pt.X, pt.Y, cr.Right - cr.Left, cr.Bottom - cr.Top };
    }

    public static void Click(int x, int y, int clicks) {
        SetCursorPos(x, y);
        Thread.Sleep(70);
        for (int i = 0; i < clicks; i++) {
            mouse_event(0x0002, 0, 0, 0, UIntPtr.Zero);
            Thread.Sleep(40);
            mouse_event(0x0004, 0, 0, 0, UIntPtr.Zero);
            Thread.Sleep(60);
        }
    }

    public static void SendVk(ushort vk, bool ctrl) {
        var list = new System.Collections.Generic.List<INPUT>();
        if (ctrl) {
            list.Add(new INPUT { type = INPUT_KEYBOARD, U = new InputUnion { ki = new KEYBDINPUT { wVk = 0x11 } } });
        }
        list.Add(new INPUT { type = INPUT_KEYBOARD, U = new InputUnion { ki = new KEYBDINPUT { wVk = vk } } });
        list.Add(new INPUT { type = INPUT_KEYBOARD, U = new InputUnion { ki = new KEYBDINPUT { wVk = vk, dwFlags = KEYEVENTF_KEYUP } } });
        if (ctrl) {
            list.Add(new INPUT { type = INPUT_KEYBOARD, U = new InputUnion { ki = new KEYBDINPUT { wVk = 0x11, dwFlags = KEYEVENTF_KEYUP } } });
        }
        var arr = list.ToArray();
        SendInput((uint)arr.Length, arr, Marshal.SizeOf(typeof(INPUT)));
    }

    public static void TypeUnicode(string text) {
        foreach (char c in text) {
            var inputs = new INPUT[2];
            inputs[0] = new INPUT { type = INPUT_KEYBOARD, U = new InputUnion { ki = new KEYBDINPUT { wScan = c, dwFlags = KEYEVENTF_UNICODE } } };
            inputs[1] = new INPUT { type = INPUT_KEYBOARD, U = new InputUnion { ki = new KEYBDINPUT { wScan = c, dwFlags = KEYEVENTF_UNICODE | KEYEVENTF_KEYUP } } };
            SendInput(2, inputs, Marshal.SizeOf(typeof(INPUT)));
            Thread.Sleep(20);
        }
    }

    public static string GetWallpaper() {
        var sb = new StringBuilder(1024);
        if (SystemParametersInfoW(0x0073, (uint)sb.Capacity, sb, 0)) {
            return sb.ToString();
        }
        return "";
    }

    public static bool SetWallpaper(string path) {
        return SystemParametersInfoW(0x0014, 0, path, 0x01 | 0x02);
    }
}
"@
[WinR4]::SetProcessDPIAware() | Out-Null

$curWall = [WinR4]::GetWallpaper()
if ([string]::IsNullOrWhiteSpace($curWall) -or -not (Test-Path $curWall)) {
    $seedWall = Join-Path $Out "tools\r4-wallpaper.jpg"
    $bmp = New-Object System.Drawing.Bitmap(640, 360)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.Clear([System.Drawing.Color]::FromArgb(40, 90, 160))
    $g.Dispose()
    $bmp.Save($seedWall, [System.Drawing.Imaging.ImageFormat]::Jpeg)
    $bmp.Dispose()
    [WinR4]::SetWallpaper($seedWall) | Out-Null
    $curWall = [WinR4]::GetWallpaper()
}
Write-Host "WALLPAPER=$curWall"

$WinRtOcrScript = Join-Path $Out "tools\winrt-ocr.ps1"
@'
param([string]$ImagePath, [string]$Needle)
try {
    Add-Type -AssemblyName System.Runtime.WindowsRuntime
    $asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {
        $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'
    })[0]
    function Await($WinRtTask, $ResultType) {
        $asTask = $asTaskGeneric.MakeGenericMethod($ResultType)
        $netTask = $asTask.Invoke($null, @($WinRtTask))
        $netTask.Wait(-1) | Out-Null
        $netTask.Result
    }
    [Windows.Storage.StorageFile, Windows.Storage, ContentType=WindowsRuntime] | Out-Null
    [Windows.Graphics.Imaging.BitmapDecoder, Windows.Graphics.Imaging, ContentType=WindowsRuntime] | Out-Null
    [Windows.Graphics.Imaging.SoftwareBitmap, Windows.Graphics.Imaging, ContentType=WindowsRuntime] | Out-Null
    [Windows.Media.Ocr.OcrEngine, Windows.Foundation, ContentType=WindowsRuntime] | Out-Null
    $engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
    if (-not $engine) {
        $lang = [Windows.Globalization.Language, Windows.Globalization, ContentType=WindowsRuntime]::new("en-US")
        $engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromLanguage($lang)
    }
    if (-not $engine) { exit 2 }
    $file = Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync($ImagePath)) ([Windows.Storage.StorageFile])
    $stream = Await ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
    $decoder = Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
    $bitmap = Await ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
    $result = Await ($engine.RecognizeAsync($bitmap)) ([Windows.Media.Ocr.OcrResult])
    foreach ($line in $result.Lines) {
        foreach ($word in $line.Words) {
            if ($word.Text.ToLower().Contains($Needle.ToLower())) {
                $r = $word.BoundingRect
                $cx = [int]($r.X + $r.Width / 2.0)
                $cy = [int]($r.Y + $r.Height / 2.0)
                Write-Output "$cx $cy $($word.Text)"
                exit 0
            }
        }
    }
    exit 1
} catch {
    Write-Error $_
    exit 3
}
'@ | Set-Content -Path $WinRtOcrScript -Encoding UTF8

function Capture-Rect([int]$x, [int]$y, [int]$w, [int]$h, [string]$path) {
    $bmp = New-Object System.Drawing.Bitmap($w, $h)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($x, $y, 0, 0, $bmp.Size)
    $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose()
    $bmp.Dispose()
}

function Start-Cap([string]$exe, [string]$prof, [string]$logBase, [hashtable]$extraEnv) {
    New-Item -ItemType Directory -Force -Path "$prof\recordings", "$prof\logs" | Out-Null
    '{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0,"theme":"dark","uiLanguage":"en"}}' | Set-Content -Path "$prof\store" -Encoding UTF8
    $env:CAP_GPUI_APP_DATA_DIR = $prof
    $env:CAP_GPUI_RECORDINGS_DIR = "$prof\recordings"
    $env:CAP_GPUI_LOG_DIR = "$prof\logs"
    $env:CAP_GPUI_TAURI_STORE = "$prof\store"
    $env:CAP_GPUI_AUTO_NO_MIC = "1"
    $env:CAP_GPUI_NO_TRAY = "1"
    $env:CAP_GPUI_LOCALE = "en"
    Remove-Item Env:CAP_RENDER_FORCE_SOFTWARE_ADAPTER -ErrorAction SilentlyContinue
    $env:RUST_LOG = "cap_gpui=info,cap_rendering=debug,wgpu_core=warn,wgpu_hal=warn"
    Remove-Item Env:CAP_GPUI_AUTO_ADD_TRACK -ErrorAction SilentlyContinue
    Remove-Item Env:CAP_GPUI_AUTO_DESKTOP_BACKGROUND -ErrorAction SilentlyContinue
    foreach ($k in $extraEnv.Keys) {
        Set-Item -Path "Env:$k" -Value $extraEnv[$k]
    }
    return Start-Process -FilePath $exe -RedirectStandardOutput "$logBase.out.log" -RedirectStandardError "$logBase.err.log" -PassThru
}

function Stop-Cap($proc) {
    if ($proc -and -not $proc.HasExited) {
        try { $proc.Kill() } catch {}
        Start-Sleep -Milliseconds 300
    }
}

function Wait-Win([int]$pidVal, [string]$title, [int]$minW, [int]$minH, [int]$maxW, [int]$timeoutMs) {
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt $timeoutMs) {
        $h = [WinR4]::FindWindowByPid($pidVal, $title, $minW, $minH, $maxW)
        if ($h -ne [IntPtr]::Zero) { return $h }
        Start-Sleep -Milliseconds 80
    }
    return [IntPtr]::Zero
}

function Get-CapDirs([string]$prof) {
    return @(Get-ChildItem -Path "$prof\recordings" -Directory -Filter "*.cap" -ErrorAction SilentlyContinue | Sort-Object Name)
}

function Read-PrettyName([string]$prof) {
    $caps = Get-CapDirs $prof
    if ($caps.Count -eq 0) { return "none" }
    $metaPath = Join-Path $caps[0].FullName "recording-meta.json"
    if (-not (Test-Path $metaPath)) { return "missing-meta" }
    return (Get-Content $metaPath -Raw | ConvertFrom-Json).pretty_name
}

function Read-ProjectSummary([string]$prof) {
    $caps = Get-CapDirs $prof
    if ($caps.Count -eq 0) { return @{ exists=$false; textCount=0; bgType="none"; bgPath="" } }
    $cfgPath = Join-Path $caps[0].FullName "project-config.json"
    if (-not (Test-Path $cfgPath)) { return @{ exists=$false; textCount=0; bgType="missing"; bgPath="" } }
    $cfg = Get-Content $cfgPath -Raw | ConvertFrom-Json
    $textCount = 0
    if ($cfg.timeline -and $cfg.timeline.textSegments) { $textCount = @($cfg.timeline.textSegments).Count }
    $bgType = ""
    $bgPath = ""
    if ($cfg.background -and $cfg.background.source) {
        $bgType = "$($cfg.background.source.type)"
        $bgPath = "$($cfg.background.source.path)"
    }
    return @{ exists=$true; textCount=$textCount; bgType=$bgType; bgPath=$bgPath }
}

$TablePath = Join-Path $Out "r4-win-kept-table.txt"
$header = @(
    "base=aa392bc848bb3fb7b202031e947c02994e941341 head=6d8842b27814b353627df4b0fd9ca3c3b913e8f3"
    "| build  | row                  | before_close                                         | after_close                                          |"
    "|--------|----------------------|------------------------------------------------------|------------------------------------------------------|"
)
$header | Set-Content -Path $TablePath -Encoding UTF8

$Failures = 0

foreach ($entry in @(@("base", $BaseBin), @("head", $HeadBin))) {
    $label = $entry[0]
    $exe = $entry[1]

    $prof = Join-Path $Out "prof-r2-$label"
    $p = Start-Cap $exe $prof (Join-Path $Out "logs\r2-$label") @{ CAP_GPUI_AUTO_ADD_TRACK = "text" }
    try {
        $mwin = Wait-Win $p.Id "" 300 220 450 15000
        if ($mwin -eq [IntPtr]::Zero) { throw "main window timeout ($label row2)" }
        [WinR4]::SetForegroundWindow($mwin) | Out-Null
        Start-Sleep -Milliseconds 300
        $mr = [WinR4]::GetClientScreenRect($mwin)
        [WinR4]::Click(($mr[0] + $mr[2] - 134), ($mr[1] + 18), 1)
        $ewin = Wait-Win $p.Id "Cap Editor" 600 400 0 15000
        if ($ewin -eq [IntPtr]::Zero) { throw "editor window timeout ($label row2)" }
        $swWait = [System.Diagnostics.Stopwatch]::StartNew()
        $summary = Read-ProjectSummary $prof
        while ($swWait.ElapsedMilliseconds -lt 15000 -and $summary.textCount -lt 1) {
            Start-Sleep -Milliseconds 250
            $summary = Read-ProjectSummary $prof
        }
        Start-Sleep -Milliseconds 800
        $openCnt = (Get-CapDirs $prof).Count
        $summary = Read-ProjectSummary $prof
        $er = [WinR4]::GetClientScreenRect($ewin)
        Capture-Rect $er[0] $er[1] $er[2] $er[3] (Join-Path $Out "r4-win-text-$label-before.png")
        [WinR4]::PostMessageW($ewin, [WinR4]::WM_CLOSE, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null
        Start-Sleep -Milliseconds 2200
        $afterCnt = (Get-CapDirs $prof).Count
        $afterNames = ((Get-CapDirs $prof) | ForEach-Object { $_.Name }) -join ","
        $rowLine = ("| {0,-6} | {1,-20} | {2,-52} | {3,-52} |" -f $label, "row2:add-text", "open=$openCnt textSegments=$($summary.textCount)", "after_count=$afterCnt ($afterNames)")
        $rowLine | Add-Content -Path $TablePath -Encoding UTF8
        Write-Host $rowLine
        if ($openCnt -ne 1 -or $summary.textCount -lt 1 -or $afterCnt -ne 1) { $Failures++ }
    } finally {
        Stop-Cap $p
        Remove-Item -Recurse -Force $prof -ErrorAction SilentlyContinue
    }

    $prof = Join-Path $Out "prof-r3-$label"
    $p = Start-Cap $exe $prof (Join-Path $Out "logs\r3-$label") @{}
    try {
        $mwin = Wait-Win $p.Id "" 300 220 450 15000
        if ($mwin -eq [IntPtr]::Zero) { throw "main window timeout ($label row3)" }
        [WinR4]::SetForegroundWindow($mwin) | Out-Null
        Start-Sleep -Milliseconds 300
        $mr = [WinR4]::GetClientScreenRect($mwin)
        [WinR4]::Click(($mr[0] + $mr[2] - 134), ($mr[1] + 18), 1)
        $ewin = Wait-Win $p.Id "Cap Editor" 600 400 0 15000
        if ($ewin -eq [IntPtr]::Zero) { throw "editor window timeout ($label row3)" }
        Start-Sleep -Milliseconds 4000
        $openCnt = (Get-CapDirs $prof).Count
        [WinR4]::SetForegroundWindow($ewin) | Out-Null
        Start-Sleep -Milliseconds 300
        $er = [WinR4]::GetClientScreenRect($ewin)
        $stripPng = Join-Path $Out "tools\win-strip-$label.png"
        Capture-Rect $er[0] $er[1] $er[2] ([Math]::Min(80, $er[3])) $stripPng
        $ocrSrc = "fallback"
        $tx = $er[0] + 34
        $ty = $er[1] + 26
        $ocrOut = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $WinRtOcrScript $stripPng "Untitled" 2>$null
        if ($LASTEXITCODE -eq 0 -and $ocrOut) {
            $parts = ($ocrOut | Select-Object -First 1).Trim().Split(" ")
            if ($parts.Count -ge 2) {
                $tx = $er[0] + [int]$parts[0]
                $ty = $er[1] + [int]$parts[1]
                $ocrSrc = "winrt"
            }
        }
        [WinR4]::Click($tx, $ty, 1)
        Start-Sleep -Milliseconds 250
        [WinR4]::SendVk(0x41, $true)
        Start-Sleep -Milliseconds 150
        Set-Clipboard -Value "Renamed Demo Project"
        [WinR4]::SendVk(0x56, $true)
        Start-Sleep -Milliseconds 250
        [WinR4]::SendVk(0x0D, $false)
        Start-Sleep -Milliseconds 1100
        $beforeName = Read-PrettyName $prof
        if ($beforeName -ne "Renamed Demo Project") {
            $ocrSrc = "$ocrSrc+retry"
            [WinR4]::SetForegroundWindow($ewin) | Out-Null
            Start-Sleep -Milliseconds 200
            [WinR4]::Click(($er[0] + 34), ($er[1] + 26), 2)
            Start-Sleep -Milliseconds 250
            [WinR4]::SendVk(0x41, $true)
            Start-Sleep -Milliseconds 150
            Set-Clipboard -Value "Renamed Demo Project"
            [WinR4]::SendVk(0x56, $true)
            Start-Sleep -Milliseconds 250
            [WinR4]::SendVk(0x0D, $false)
            Start-Sleep -Milliseconds 1100
            $beforeName = Read-PrettyName $prof
        }
        Capture-Rect $er[0] $er[1] $er[2] $er[3] (Join-Path $Out "r4-win-rename-$label-before.png")
        [WinR4]::PostMessageW($ewin, [WinR4]::WM_CLOSE, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null
        Start-Sleep -Milliseconds 2200
        $afterCnt = (Get-CapDirs $prof).Count
        $afterName = Read-PrettyName $prof
        $rowLine = ("| {0,-6} | {1,-20} | {2,-52} | {3,-52} |" -f $label, "row3:real-rename", "open=$openCnt ocr=$ocrSrc before='$beforeName'", "after_count=$afterCnt after='$afterName'")
        $rowLine | Add-Content -Path $TablePath -Encoding UTF8
        Write-Host $rowLine
        if ($openCnt -ne 1 -or $beforeName -ne "Renamed Demo Project" -or $afterCnt -ne 1 -or $afterName -ne "Renamed Demo Project") { $Failures++ }
    } finally {
        Stop-Cap $p
        Remove-Item -Recurse -Force $prof -ErrorAction SilentlyContinue
    }

    $prof = Join-Path $Out "prof-r4-$label"
    $p = Start-Cap $exe $prof (Join-Path $Out "logs\r4-$label") @{ CAP_GPUI_AUTO_DESKTOP_BACKGROUND = "1" }
    try {
        $mwin = Wait-Win $p.Id "" 300 220 450 15000
        if ($mwin -eq [IntPtr]::Zero) { throw "main window timeout ($label row4)" }
        [WinR4]::SetForegroundWindow($mwin) | Out-Null
        Start-Sleep -Milliseconds 300
        $mr = [WinR4]::GetClientScreenRect($mwin)
        [WinR4]::Click(($mr[0] + $mr[2] - 134), ($mr[1] + 18), 1)
        $ewin = Wait-Win $p.Id "Cap Editor" 600 400 0 15000
        if ($ewin -eq [IntPtr]::Zero) { throw "editor window timeout ($label row4)" }
        $swWait = [System.Diagnostics.Stopwatch]::StartNew()
        $summary = Read-ProjectSummary $prof
        while ($swWait.ElapsedMilliseconds -lt 15000 -and -not ($summary.bgType -eq "wallpaper" -and -not [string]::IsNullOrWhiteSpace($summary.bgPath))) {
            Start-Sleep -Milliseconds 250
            $summary = Read-ProjectSummary $prof
        }
        Start-Sleep -Milliseconds 800
        $openCnt = (Get-CapDirs $prof).Count
        $summary = Read-ProjectSummary $prof
        $er = [WinR4]::GetClientScreenRect($ewin)
        Capture-Rect $er[0] $er[1] $er[2] $er[3] (Join-Path $Out "r4-win-bg-$label-before.png")
        [WinR4]::PostMessageW($ewin, [WinR4]::WM_CLOSE, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null
        Start-Sleep -Milliseconds 2200
        $afterCnt = (Get-CapDirs $prof).Count
        $afterNames = ((Get-CapDirs $prof) | ForEach-Object { $_.Name }) -join ","
        $bgChanged = ($summary.bgType -eq "wallpaper" -and -not [string]::IsNullOrWhiteSpace($summary.bgPath))
        $rowLine = ("| {0,-6} | {1,-20} | {2,-52} | {3,-52} |" -f $label, "row4:bg-only", "open=$openCnt bgType=$($summary.bgType) changed=$bgChanged", "after_count=$afterCnt ($afterNames)")
        $rowLine | Add-Content -Path $TablePath -Encoding UTF8
        Write-Host $rowLine
        if ($openCnt -ne 1 -or -not $bgChanged -or $afterCnt -ne 1) { $Failures++ }
    } finally {
        Stop-Cap $p
        Remove-Item -Recurse -Force $prof -ErrorAction SilentlyContinue
    }
}

Write-Host ""
Get-Content $TablePath
Write-Host "FAILURES=$Failures"
exit $Failures
