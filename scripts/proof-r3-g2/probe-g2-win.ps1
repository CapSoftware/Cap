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
Add-Type -AssemblyName System.Windows.Forms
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

function Mouse-Drag([int]$x1, [int]$y1, [int]$x2, [int]$y2) {
    [WinR4]::SetCursorPos($x1, $y1) | Out-Null
    Start-Sleep -Milliseconds 120
    [WinR4]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds 80
    for ($i = 1; $i -le 20; $i++) {
        $x = [int]($x1 + ($x2 - $x1) * $i / 20)
        $y = [int]($y1 + ($y2 - $y1) * $i / 20)
        [WinR4]::SetCursorPos($x, $y) | Out-Null
        Start-Sleep -Milliseconds 25
    }
    Start-Sleep -Milliseconds 80
    [WinR4]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds 200
}

$OcrScript = Join-Path $Out "tools\winrt-ocr-dump.ps1"
@'
param([string]$ImagePath, [string]$OutPath)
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
$file = Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync($ImagePath)) ([Windows.Storage.StorageFile])
$stream = Await ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
$decoder = Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
$bitmap = Await ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
$result = Await ($engine.RecognizeAsync($bitmap)) ([Windows.Media.Ocr.OcrResult])
$lines = @()
foreach ($line in $result.Lines) {
    foreach ($word in $line.Words) {
        $r = $word.BoundingRect
        $lines += ("{0}`t{1}`t{2}`t{3}" -f [int]($r.X + $r.Width / 2.0), [int]($r.Y + $r.Height / 2.0), $word.Text, $line.Text)
    }
}
$lines | Set-Content -Path $OutPath -Encoding UTF8
'@ | Set-Content -Path $OcrScript -Encoding UTF8

Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class G2Mon {
    [StructLayout(LayoutKind.Sequential)] public struct PT { public int X, Y; }
    [DllImport("user32.dll")] public static extern IntPtr MonitorFromPoint(PT pt, uint flags);
    public static long Primary() { return MonitorFromPoint(new PT { X = 0, Y = 0 }, 1).ToInt64(); }
}
"@
$MonId = [G2Mon]::Primary()
Write-Host "PRIMARY_MONITOR=$MonId"
$Screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$ScrW = $Screen.Width
$ScrH = $Screen.Height
Write-Host "SCREEN=${SW}x${SH}"

function Shot([string]$name) {
    $path = Join-Path $Out $name
    Capture-Rect 0 0 $ScrW $ScrH $path
    return $path
}

function Ocr([string]$png) {
    $dump = "$png.ocr.txt"
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $OcrScript $png $dump 2>$null | Out-Null
    if (-not (Test-Path $dump)) { return @() }
    return @(Get-Content $dump | ForEach-Object {
        $p = $_.Split("`t")
        [pscustomobject]@{ X = [int]$p[0]; Y = [int]$p[1]; Word = $p[2]; Line = $p[3] }
    })
}

function Find-Word($words, [string]$needle, [int]$minY = 0) {
    return $words | Where-Object { $_.Word -eq $needle -and $_.Y -ge $minY } | Select-Object -First 1
}

function Has-Text($words, [string]$needle) {
    return [bool]($words | Where-Object { $_.Line -like "*$needle*" } | Select-Object -First 1)
}

function Capture-Rect([int]$x, [int]$y, [int]$w, [int]$h, [string]$path) {
    $bmp = New-Object System.Drawing.Bitmap($w, $h)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($x, $y, 0, 0, $bmp.Size)
    $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose()
    $bmp.Dispose()
}

function Write-Store([string]$prof, [string]$mode, [string]$theme, $cameraId, $lastSelection) {
    $store = [ordered]@{
        general_settings = [ordered]@{
            hasCompletedOnboarding = $true; hasCompletedStartup = $true; enableNotifications = $false
            enableTelemetry = $false; recordingCountdown = 0; theme = $theme; uiLanguage = "en"
            serverUrl = "http://127.0.0.1:9"
        }
        recording_settings = [ordered]@{ mode = $mode; cameraId = $cameraId; micName = $null }
        gpui_all_in_one = [ordered]@{ helpShown = 3; rememberLastSelection = $true }
    }
    if ($lastSelection) { $store.gpui_all_in_one.lastSelection = $lastSelection }
    ($store | ConvertTo-Json -Depth 8) | Set-Content -Path "$prof\store" -Encoding UTF8
}

function Start-Cap([string]$exe, [string]$prof, [string]$logBase) {
    New-Item -ItemType Directory -Force -Path "$prof\recordings", "$prof\logs" | Out-Null
    $s = Get-Content "$prof\store" -Raw | ConvertFrom-Json
    if ($s.general_settings.serverUrl -ne "http://127.0.0.1:9") { throw "store serverUrl not set before launch" }
    $env:CAP_GPUI_APP_DATA_DIR = $prof
    $env:CAP_GPUI_RECORDINGS_DIR = "$prof\recordings"
    $env:CAP_GPUI_LOG_DIR = "$prof\logs"
    $env:CAP_GPUI_TAURI_STORE = "$prof\store"
    $env:CAP_GPUI_NO_TRAY = "1"
    $env:CAP_GPUI_LOCALE = "en"
    $env:CAP_GPUI_AUTO_HOTKEY = "screenshotAllInOne"
    Remove-Item Env:CAP_RENDER_FORCE_SOFTWARE_ADAPTER -ErrorAction SilentlyContinue
    $env:RUST_LOG = "info,cap_recording::feeds::camera=trace,cap_camera=debug,cap_camera_windows=debug,wgpu_core=warn,wgpu_hal=warn"
    return Start-Process -FilePath $exe -RedirectStandardOutput "$logBase.out.log" -RedirectStandardError "$logBase.err.log" -PassThru
}

function Stop-Cap($proc) {
    if ($proc -and -not $proc.HasExited) {
        try { $proc.Kill() } catch {}
        Start-Sleep -Milliseconds 500
    }
}

function Camera-Opens([string]$logBase, [string]$prof) {
    $files = @("$logBase.out.log", "$logBase.err.log") + @(Get-ChildItem -Path "$prof\logs" -File -Recurse -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName })
    $n = 0
    foreach ($f in $files) {
        if (Test-Path $f) {
            $n += @(Select-String -Path $f -Pattern "CameraFeed.SetInput|Starting camera capture|Camera capture thread|setup_camera" -ErrorAction SilentlyContinue).Count
        }
    }
    return $n
}

function Overlay-Up([int]$pidVal) {
    return ([WinR4]::FindWindowByPid($pidVal, "", [int]($ScrW * 0.9), [int]($ScrH * 0.85), 0) -ne [IntPtr]::Zero)
}

function Wait-Overlay([int]$pidVal, [int]$timeoutMs) {
    $timer = [System.Diagnostics.Stopwatch]::StartNew()
    while ($timer.ElapsedMilliseconds -lt $timeoutMs) {
        if (Overlay-Up $pidVal) { return $true }
        Start-Sleep -Milliseconds 150
    }
    return $false
}

function Bar-Words([string]$png) {
    $w = Ocr $png
    $cam = Find-Word $w "Camera"
    $mic = Find-Word $w "Mic"
    $shot = Find-Word $w "Screenshot"
    $studio = Find-Word $w "Studio"
    $instant = Find-Word $w "Instant"
    return [pscustomobject]@{ Words = $w; Camera = $cam; Mic = $mic; Screenshot = $shot; Studio = $studio; Instant = $instant }
}

function Read-Header([string]$exe) {
    $h = Join-Path (Split-Path $exe) ((Split-Path $exe -Leaf) -replace '\.exe$', '.header.txt')
    $t = (Get-Content $h) -join " "
    $sha = (Get-FileHash -Algorithm SHA256 $exe).Hash.ToLower()
    return "$t run_host=$env:COMPUTERNAME run_sha256=$sha"
}

$Table = Join-Path $Out "g2-win-table.md"
@(
    "# G2 Windows rows (base 637e5963e7 vs head 2ed2973fd5), windows-2022 run host $env:COMPUTERNAME, screen ${SW}x${SH}",
    "",
    "base: $(Read-Header $BaseBin)",
    "head: $(Read-Header $HeadBin)",
    "",
    "| build | row | result | evidence |",
    "|---|---|---|---|"
) | Set-Content -Path $Table -Encoding UTF8

function Row([string]$build, [string]$row, [string]$result, [string]$evidence) {
    $line = "| $build | $row | $result | $evidence |"
    $line | Add-Content -Path $Table -Encoding UTF8
    Write-Host $line
}

$Saved = @{}

foreach ($entry in @(@("base", $BaseBin), @("head", $HeadBin))) {
    $label = $entry[0]
    $exe = $entry[1]

    # W1 hard condition: camera OFF, Quick Capture in Studio, then draw a selection so it is remembered.
    $prof = Join-Path $Out "prof-w1-$label"
    New-Item -ItemType Directory -Force -Path $prof | Out-Null
    Write-Store $prof "studio" "dark" $null $null
    $logBase = Join-Path $Out "logs\w1-$label"
    $p = Start-Cap $exe $prof $logBase
    try {
        $up = Wait-Overlay $p.Id 25000
        Start-Sleep -Milliseconds 2500
        $png = Shot "w1-$label-studio-camera-off.png"
        $bw = Bar-Words $png
        Start-Sleep -Milliseconds 4000
        $opens = Camera-Opens $logBase $prof
        Row $label "W1 camera OFF -> Quick Capture Studio" ($(if ($opens -eq 0) { "PASS 0 camera opens" } else { "FAIL $opens camera log lines" })) "overlay=$up camera_btn=$([bool]$bw.Camera) mic_btn=$([bool]$bw.Mic) still=w1-$label-studio-camera-off.png"
        Mouse-Drag ([int]($ScrW * 0.30)) ([int]($ScrH * 0.30)) ([int]($ScrW * 0.62)) ([int]($ScrH * 0.62))
        Start-Sleep -Milliseconds 1500
        Shot "w1-$label-selection.png" | Out-Null
        [WinR4]::SendVk(0x1B, $false); Start-Sleep -Milliseconds 700
        [WinR4]::SendVk(0x1B, $false); Start-Sleep -Milliseconds 1500
        $st = Get-Content "$prof\store" -Raw | ConvertFrom-Json
        $Saved[$label] = $st.gpui_all_in_one.lastSelection
        $opens2 = Camera-Opens $logBase $prof
        Row $label "W1b after draw + close" ($(if ($opens2 -eq 0) { "PASS 0 camera opens" } else { "FAIL $opens2" })) "lastSelection=$($st.gpui_all_in_one.lastSelection | ConvertTo-Json -Compress) overlay_after=$(Overlay-Up $p.Id)"
    } catch {
        Row $label "W1" "ERROR" "$_"
    } finally { Stop-Cap $p }

    # W2 remembered selection + camera ON in the store (no camera device on a hosted runner).
    $prof = Join-Path $Out "prof-w2-$label"
    New-Item -ItemType Directory -Force -Path $prof | Out-Null
    $sel = $Saved[$label]
    if (-not $sel) { $sel = [ordered]@{ screenId = "$MonId"; x = 300; y = 200; width = 400; height = 300 } }
    Write-Store $prof "studio" "dark" ([ordered]@{ DeviceID = "g2-probe-camera" }) $sel
    $logBase = Join-Path $Out "logs\w2-$label"
    $p = Start-Cap $exe $prof $logBase
    try {
        $up = Wait-Overlay $p.Id 25000
        Start-Sleep -Milliseconds 3500
        $png = Shot "w2-$label-remembered-camera-on.png"
        $bw = Bar-Words $png
        $opens = Camera-Opens $logBase $prof
        $camWins = @()
        [WinR4]::EnumWindows({ param($h, $l)
            $wpid = 0; [WinR4]::GetWindowThreadProcessId($h, [ref]$wpid) | Out-Null
            if ($wpid -eq $p.Id -and [WinR4]::IsWindowVisible($h)) {
                $r = New-Object WinR4+RECT; [WinR4]::GetWindowRect($h, [ref]$r) | Out-Null
                $script:camWins += "$([WinR4]::GetTitle($h))@$($r.Left),$($r.Top),$($r.Right - $r.Left)x$($r.Bottom - $r.Top)"
            }
            return $true }, [IntPtr]::Zero) | Out-Null
        Row $label "W2 remembered selection + camera ON (store id, no device on runner)" "selection=$($sel | ConvertTo-Json -Compress) camera_log_lines=$opens" "overlay=$up camera_btn=$([bool]$bw.Camera) windows=[$($camWins -join '; ')] still=w2-$label-remembered-camera-on.png"
    } catch {
        Row $label "W2" "ERROR" "$_"
    } finally { Stop-Cap $p }

    # W3 stills per mode and theme, plus device menu open.
    foreach ($theme in @("dark", "light")) {
        foreach ($mode in @("studio", "instant", "screenshot")) {
            $prof = Join-Path $Out "prof-w3-$label-$mode-$theme"
            New-Item -ItemType Directory -Force -Path $prof | Out-Null
            Write-Store $prof $mode $theme $null $null
            $logBase = Join-Path $Out "logs\w3-$label-$mode-$theme"
            $p = Start-Cap $exe $prof $logBase
            try {
                $up = Wait-Overlay $p.Id 25000
                Start-Sleep -Milliseconds 2500
                $name = "w3-$label-$mode-$theme.png"
                $bw = Bar-Words (Shot $name)
                $menu = "n/a"
                if ($mode -ne "screenshot" -and $bw.Camera) {
                    [WinR4]::Click($bw.Camera.X, ($bw.Camera.Y - 14), 1)
                    Start-Sleep -Milliseconds 1200
                    $mw = Ocr (Shot "w3-$label-$mode-$theme-camera-menu.png")
                    $menu = "camera_menu_open=$(Has-Text $mw 'No camera')"
                    if ($mode -eq "studio") {
                        [WinR4]::SendVk(0x1B, $false); Start-Sleep -Milliseconds 800
                        $bw2 = Bar-Words (Shot "w3-$label-$mode-$theme-after-esc.png")
                        if ($bw.Camera) {
                            [WinR4]::Click(($bw.Camera.X + 64), ($bw.Camera.Y - 14), 1)
                            Start-Sleep -Milliseconds 1200
                            $mw = Ocr (Shot "w3-$label-$mode-$theme-mic-menu.png")
                            $menu += " mic_menu_open=$(Has-Text $mw 'No microphone')"
                        }
                    }
                }
                $want = if ($mode -eq "screenshot") { "no Camera/Mic" } else { "Camera+Mic" }
                Row $label "W3 bar $mode $theme" "camera_btn=$([bool]$bw.Camera) mic_btn=$([bool]$bw.Mic) (head wants $want)" "overlay=$up $menu still=$name"
            } catch {
                Row $label "W3 $mode $theme" "ERROR" "$_"
            } finally { Stop-Cap $p }
        }
    }

    # W4 Escape order, menu closes on mode switch and on a fresh draw.
    $prof = Join-Path $Out "prof-w4-$label"
    New-Item -ItemType Directory -Force -Path $prof | Out-Null
    Write-Store $prof "studio" "dark" $null $null
    $logBase = Join-Path $Out "logs\w4-$label"
    $p = Start-Cap $exe $prof $logBase
    try {
        $up = Wait-Overlay $p.Id 25000
        Start-Sleep -Milliseconds 2500
        $bw = Bar-Words (Shot "w4-$label-start.png")
        if (-not $bw.Camera) {
            Row $label "W4 escape order" "NO CAMERA BUTTON" "overlay=$up (expected on base)"
        } else {
            [WinR4]::Click($bw.Camera.X, ($bw.Camera.Y - 14), 1)
            Start-Sleep -Milliseconds 1200
            $m1 = Has-Text (Ocr (Shot "w4-$label-menu-open.png")) "No camera"
            [WinR4]::SendVk(0x1B, $false); Start-Sleep -Milliseconds 900
            $w2 = Ocr (Shot "w4-$label-esc1.png")
            $m2 = Has-Text $w2 "No camera"
            $o2 = Overlay-Up $p.Id
            $bar2 = [bool](Find-Word $w2 "Camera")
            [WinR4]::SendVk(0x1B, $false); Start-Sleep -Milliseconds 1500
            Shot "w4-$label-esc2.png" | Out-Null
            $o3 = Overlay-Up $p.Id
            $ok = $m1 -and (-not $m2) -and $o2 -and $bar2 -and (-not $o3)
            Row $label "W4a Escape: menu first, then Quick Capture" ($(if ($ok) { "PASS" } else { "FAIL" })) "menu_open=$m1 esc1:menu_open=$m2 overlay=$o2 bar=$bar2 esc2:overlay=$o3"
        }
    } catch {
        Row $label "W4a" "ERROR" "$_"
    } finally { Stop-Cap $p }

    $prof = Join-Path $Out "prof-w4b-$label"
    New-Item -ItemType Directory -Force -Path $prof | Out-Null
    Write-Store $prof "studio" "dark" $null $null
    $logBase = Join-Path $Out "logs\w4b-$label"
    $p = Start-Cap $exe $prof $logBase
    try {
        $up = Wait-Overlay $p.Id 25000
        Start-Sleep -Milliseconds 2500
        $bw = Bar-Words (Shot "w4b-$label-start.png")
        if ($bw.Camera) {
            [WinR4]::Click($bw.Camera.X, ($bw.Camera.Y - 14), 1)
            Start-Sleep -Milliseconds 1200
            $m1 = Has-Text (Ocr (Shot "w4b-$label-menu-open.png")) "No camera"
            [WinR4]::Click(($bw.Camera.X - 411), ($bw.Camera.Y - 14), 1)
            Start-Sleep -Milliseconds 1500
            $w2 = Ocr (Shot "w4b-$label-switched-screenshot.png")
            $m2 = Has-Text $w2 "No camera"
            $cam2 = [bool](Find-Word $w2 "Camera")
            Row $label "W4b menu closes on switch to Screenshot" ($(if ($m1 -and -not $m2 -and -not $cam2) { "PASS" } else { "FAIL" })) "menu_open=$m1 after_switch:menu_open=$m2 camera_btn=$cam2"
            $st = $true
            [WinR4]::Click(($bw.Camera.X - 338), ($bw.Camera.Y - 14), 1); Start-Sleep -Milliseconds 1500
            $bw3 = Bar-Words (Shot "w4b-$label-back-studio.png")
            if ($bw3.Camera) {
                [WinR4]::Click($bw3.Camera.X, ($bw3.Camera.Y - 14), 1)
                Start-Sleep -Milliseconds 1200
                $m3 = Has-Text (Ocr (Shot "w4b-$label-menu-open2.png")) "No camera"
                Mouse-Drag ([int]($ScrW * 0.15)) ([int]($ScrH * 0.55)) ([int]($ScrW * 0.45)) ([int]($ScrH * 0.85))
                Start-Sleep -Milliseconds 1200
                $m4 = Has-Text (Ocr (Shot "w4b-$label-fresh-draw.png")) "No camera"
                Row $label "W4c menu closes on a fresh draw" ($(if ($m3 -and -not $m4) { "PASS" } else { "FAIL" })) "menu_open=$m3 after_draw:menu_open=$m4"
            } else {
                Row $label "W4c menu closes on a fresh draw" "NO CAMERA BUTTON after switching back" "studio_found=$([bool]$st)"
            }
        } else {
            Row $label "W4b/c" "NO CAMERA BUTTON" "camera=$([bool]$bw.Camera) screenshot=$([bool]$bw.Screenshot)"
        }
    } catch {
        Row $label "W4b/c" "ERROR" "$_"
    } finally { Stop-Cap $p }
}

Get-ChildItem $Out -Directory -Filter "prof-*" | ForEach-Object {
    Get-ChildItem $_.FullName -Recurse -File -Include "*.log" -ErrorAction SilentlyContinue | ForEach-Object {
        Copy-Item $_.FullName (Join-Path $Out ("logs\" + $_.Directory.Parent.Name + "-" + $_.Name)) -ErrorAction SilentlyContinue
    }
}
Get-Content $Table
