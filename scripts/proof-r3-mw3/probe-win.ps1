param(
    [Parameter(Mandatory = $true)][ValidateSet("5247", "5253")][string]$Pr,
    [Parameter(Mandatory = $true)][string]$BaseExe,
    [Parameter(Mandatory = $true)][string]$HeadExe,
    [Parameter(Mandatory = $true)][string]$OutDir,
    [Parameter(Mandatory = $true)][string]$StampDir,
    [Parameter(Mandatory = $true)][string]$Python
)

# Round 3 overlay proofs on Windows, base vs head, real app with real input
# (SendInput / SetCursorPos / mouse_event through Win32).

$ErrorActionPreference = "Continue"
$Scripts = $PSScriptRoot
New-Item -ItemType Directory -Force -Path "$OutDir\stills", "$OutDir\pairs", "$OutDir\logs", "$OutDir\.tools", "$OutDir\.wall" | Out-Null
$Out = (Resolve-Path $OutDir).Path
$BaseBin = (Resolve-Path $BaseExe).Path
$HeadBin = (Resolve-Path $HeadExe).Path
$ServerUrl = "http://127.0.0.1:9"

Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public static class R3 {
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc f, IntPtr l);
    [DllImport("user32.dll")] public static extern bool EnumChildWindows(IntPtr parent, EnumWindowsProc f, IntPtr l);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, uint d, UIntPtr e);
    [DllImport("user32.dll")] public static extern uint SendInput(uint n, INPUT[] i, int cb);
    [DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern bool SystemParametersInfoW(uint a, uint p, string v, uint w);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);

    public delegate bool EnumWindowsProc(IntPtr h, IntPtr l);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct INPUT { public uint type; public InputUnion U; }
    [StructLayout(LayoutKind.Explicit)] public struct InputUnion { [FieldOffset(0)] public KEYBDINPUT ki; [FieldOffset(0)] public MOUSEINPUT mi; }
    [StructLayout(LayoutKind.Sequential)] public struct MOUSEINPUT { public int dx, dy; public uint mouseData, dwFlags, time; public IntPtr dwExtraInfo; }
    [StructLayout(LayoutKind.Sequential)] public struct KEYBDINPUT { public ushort wVk, wScan; public uint dwFlags, time; public IntPtr dwExtraInfo; }

    public static string Title(IntPtr h) { var s = new StringBuilder(512); GetWindowTextW(h, s, 512); return s.ToString(); }
    public static string Cls(IntPtr h) { var s = new StringBuilder(256); GetClassNameW(h, s, 256); return s.ToString(); }

    public static string Windows(int pid) {
        var sb = new StringBuilder();
        EnumWindows((h, l) => {
            if (!IsWindowVisible(h)) return true;
            uint p; GetWindowThreadProcessId(h, out p);
            if (pid != 0 && (int)p != pid) return true;
            RECT r; GetWindowRect(h, out r);
            sb.AppendLine(String.Format("pid={0} cls={1} title={2} rect={3},{4},{5},{6}", p, Cls(h), Title(h), r.Left, r.Top, r.Right - r.Left, r.Bottom - r.Top));
            return true;
        }, IntPtr.Zero);
        return sb.ToString();
    }

    public static int CountBig(int pid, int minW, int minH) {
        int n = 0;
        EnumWindows((h, l) => {
            if (!IsWindowVisible(h)) return true;
            uint p; GetWindowThreadProcessId(h, out p);
            if ((int)p != pid) return true;
            RECT r; GetWindowRect(h, out r);
            if (r.Right - r.Left >= minW && r.Bottom - r.Top >= minH) n++;
            return true;
        }, IntPtr.Zero);
        return n;
    }

    public static IntPtr ByTitle(string title) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h, l) => {
            if (IsWindowVisible(h) && Title(h) == title) { found = h; return false; }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    // The desktop icon list: SysListView32 under SHELLDLL_DefView.
    public static string IconList() {
        string res = "none";
        EnumWindows((h, l) => {
            string c = Cls(h);
            if (c != "Progman" && c != "WorkerW") return true;
            EnumChildWindows(h, (ch, l2) => {
                if (Cls(ch) == "SysListView32") { res = IsWindowVisible(ch) ? "visible" : "hidden"; return false; }
                return true;
            }, IntPtr.Zero);
            return res == "none";
        }, IntPtr.Zero);
        return res;
    }

    public static void Move(int x, int y) { SetCursorPos(x, y); }
    public static void Click(int x, int y) {
        SetCursorPos(x, y); Thread.Sleep(90);
        mouse_event(0x0002, 0, 0, 0, UIntPtr.Zero); Thread.Sleep(50);
        mouse_event(0x0004, 0, 0, 0, UIntPtr.Zero); Thread.Sleep(60);
    }
    public static void Drag(int x0, int y0, int x1, int y1) {
        SetCursorPos(x0, y0); Thread.Sleep(120);
        mouse_event(0x0002, 0, 0, 0, UIntPtr.Zero); Thread.Sleep(80);
        for (int i = 1; i <= 24; i++) {
            SetCursorPos(x0 + (x1 - x0) * i / 24, y0 + (y1 - y0) * i / 24);
            mouse_event(0x0001, 0, 0, 0, UIntPtr.Zero);
            Thread.Sleep(16);
        }
        Thread.Sleep(60);
        mouse_event(0x0004, 0, 0, 0, UIntPtr.Zero); Thread.Sleep(80);
    }
    static INPUT K(ushort vk, bool up) {
        return new INPUT { type = 1, U = new InputUnion { ki = new KEYBDINPUT { wVk = vk, dwFlags = up ? 2u : 0u } } };
    }
    public static void Key(ushort vk, bool ctrl, bool alt, bool shift) {
        var l = new System.Collections.Generic.List<INPUT>();
        if (ctrl) l.Add(K(0x11, false));
        if (alt) l.Add(K(0x12, false));
        if (shift) l.Add(K(0x10, false));
        l.Add(K(vk, false)); l.Add(K(vk, true));
        if (shift) l.Add(K(0x10, true));
        if (alt) l.Add(K(0x12, true));
        if (ctrl) l.Add(K(0x11, true));
        var a = l.ToArray();
        SendInput((uint)a.Length, a, Marshal.SizeOf(typeof(INPUT)));
    }
    public static bool SetWallpaper(string path) { return SystemParametersInfoW(0x0014, 0, path, 0x01 | 0x02); }
}
"@
[R3]::SetProcessDPIAware() | Out-Null
$SW = [R3]::GetSystemMetrics(0)
$SH = [R3]::GetSystemMetrics(1)
$Monitors = [R3]::GetSystemMetrics(80)

$Ocr = Join-Path $Out ".tools\ocr.ps1"
@'
param([string]$ImagePath, [int]$MaxY = 100000)
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {
    $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'
})[0]
function Await($t, $rt) { $n = $asTaskGeneric.MakeGenericMethod($rt).Invoke($null, @($t)); $n.Wait(-1) | Out-Null; $n.Result }
[Windows.Storage.StorageFile, Windows.Storage, ContentType=WindowsRuntime] | Out-Null
[Windows.Graphics.Imaging.BitmapDecoder, Windows.Graphics.Imaging, ContentType=WindowsRuntime] | Out-Null
[Windows.Media.Ocr.OcrEngine, Windows.Foundation, ContentType=WindowsRuntime] | Out-Null
$lang = [Windows.Globalization.Language, Windows.Globalization, ContentType=WindowsRuntime]::new("en-US")
$engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromLanguage($lang)
if (-not $engine) { $engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages() }
$file = Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync($ImagePath)) ([Windows.Storage.StorageFile])
$stream = Await ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
$decoder = Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
$bitmap = Await ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
$result = Await ($engine.RecognizeAsync($bitmap)) ([Windows.Media.Ocr.OcrResult])
foreach ($line in $result.Lines) {
    foreach ($word in $line.Words) {
        $r = $word.BoundingRect
        $cy = [int]($r.Y + $r.Height / 2.0)
        if ($cy -gt $MaxY) { continue }
        Write-Output ("{0} {1} {2} | {3}" -f [int]($r.X + $r.Width / 2.0), $cy, $word.Text, $line.Text)
    }
}
'@ | Set-Content -Path $Ocr -Encoding UTF8

function Shot([string]$path) {
    $bmp = New-Object System.Drawing.Bitmap($SW, $SH)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen(0, 0, 0, 0, $bmp.Size)
    $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $bmp.Dispose()
}

function Ocr-Word([string]$png, [string]$word, [int]$maxY = 100000) {
    $lines = & pwsh -NoProfile -File $Ocr -ImagePath $png -MaxY $maxY 2>$null
    foreach ($l in $lines) {
        $parts = $l -split ' ', 4
        if ($parts.Count -ge 3 -and $parts[2].Trim('.,:;') -ieq $word) { return "$($parts[0]) $($parts[1])" }
    }
    foreach ($l in $lines) {
        $parts = $l -split ' ', 4
        if ($parts.Count -ge 3 -and $parts[2].ToLower().Contains($word.ToLower())) { return "$($parts[0]) $($parts[1])" }
    }
    return ""
}
function Ocr-Line([string]$png, [string]$needle) {
    $lines = & pwsh -NoProfile -File $Ocr -ImagePath $png 2>$null
    foreach ($l in $lines) { if ($l.ToLower().Contains($needle.ToLower())) { return (($l -split '\| ', 2)[1]) } }
    return ""
}
function ClickXY([string]$xy) { if ($xy) { $p = $xy -split ' '; [R3]::Click([int]$p[0], [int]$p[1]) } }

# Helper processes: a titled target window.
$TargetScript = Join-Path $Out ".tools\target.ps1"
@'
param([string]$Title, [int]$X, [int]$Y, [int]$W, [int]$H)
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition 'using System.Runtime.InteropServices; public static class D { [DllImport("user32.dll")] public static extern bool SetProcessDPIAware(); }'
[D]::SetProcessDPIAware() | Out-Null
$f = New-Object System.Windows.Forms.Form
$f.Text = $Title
$f.StartPosition = 'Manual'
$f.Location = New-Object System.Drawing.Point($X, $Y)
$f.Size = New-Object System.Drawing.Size($W, $H)
$f.BackColor = [System.Drawing.Color]::FromArgb(45, 108, 223)
$l = New-Object System.Windows.Forms.Label
$l.Text = $Title; $l.ForeColor = 'White'; $l.AutoSize = $true
$l.Font = New-Object System.Drawing.Font('Segoe UI', 14)
$l.Location = New-Object System.Drawing.Point(12, 12)
$f.Controls.Add($l)
$f.TopMost = $false
[System.Windows.Forms.Application]::Run($f)
'@ | Set-Content -Path $TargetScript -Encoding UTF8

$script:Target = $null
function Target-Up([string]$title, [int]$x, [int]$y, [int]$w, [int]$h) {
    Target-Down
    $script:Target = Start-Process pwsh -ArgumentList @("-NoProfile", "-File", $TargetScript, "-Title", $title, "-X", $x, "-Y", $y, "-W", $w, "-H", $h) -PassThru -WindowStyle Hidden
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt 15000) { if ([R3]::ByTitle($title) -ne [IntPtr]::Zero) { break }; Start-Sleep -Milliseconds 100 }
    Start-Sleep -Milliseconds 500
}
function Target-Down { if ($script:Target -and -not $script:Target.HasExited) { try { $script:Target.Kill() } catch {} ; Start-Sleep -Milliseconds 400 }; $script:Target = $null }

function Set-Wall([string]$path) { [R3]::SetWallpaper($path) | Out-Null; Start-Sleep -Milliseconds 1200 }

function Write-Store([string]$prof, [string]$theme, [string]$lang, [string]$mode, [string]$gx, [string]$tx) {
    New-Item -ItemType Directory -Force -Path "$prof\recordings", "$prof\logs" | Out-Null
    $g = ""; if ($gx) { $g = ",$gx" }
    $t = ""; if ($tx) { $t = ",$tx" }
    $json = "{`"general_settings`":{`"hasCompletedStartup`":true,`"hasCompletedOnboarding`":true,`"enableNotifications`":false,`"enableTelemetry`":false,`"serverUrl`":`"$ServerUrl`",`"theme`":`"$theme`",`"uiLanguage`":`"$lang`"$g},`"recording_settings`":{`"mode`":`"$mode`"},`"recording_start_safety`":{`"confirmBeforeRecordingWithoutMicrophone`":false},`"hotkeys`":{`"hotkeys`":{`"screenshotAllInOne`":{`"code`":`"KeyQ`",`"meta`":false,`"ctrl`":true,`"alt`":true,`"shift`":true},`"stopRecording`":{`"code`":`"KeyS`",`"meta`":false,`"ctrl`":true,`"alt`":true,`"shift`":true}}}$t}"
    [System.IO.File]::WriteAllText("$prof\store", $json, (New-Object System.Text.UTF8Encoding($false)))
    if (-not (Get-Content "$prof\store" -Raw).Contains("`"serverUrl`":`"$ServerUrl`"")) { throw "store missing serverUrl" }
}

$script:Cap = $null
$script:Prof = ""
$script:Log = ""
function Start-Cap([string]$exe, [string]$name, [string]$theme, [string]$lang, [string]$mode, [string]$gx, [string]$tx, [hashtable]$envs) {
    $script:Prof = Join-Path $Out (".prof-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
    Write-Store $script:Prof $theme $lang $mode $gx $tx
    $env:CAP_GPUI_APP_DATA_DIR = $script:Prof
    $env:CAP_GPUI_TAURI_STORE = "$($script:Prof)\store"
    $env:CAP_GPUI_RECORDINGS_DIR = "$($script:Prof)\recordings"
    $env:CAP_GPUI_LOG_DIR = "$($script:Prof)\logs"
    $env:CAP_GPUI_AUTO_NO_MIC = "1"
    $env:CAP_GPUI_LOCALE = $lang
    $env:RUST_LOG = "cap_gpui=info,cap_recording=info,wgpu_core=warn,wgpu_hal=warn"
    Remove-Item Env:CAP_RENDER_FORCE_SOFTWARE_ADAPTER -ErrorAction SilentlyContinue
    foreach ($k in @("CAP_GPUI_AUTO_OVERLAY", "CAP_GPUI_AUTO_WINDOW", "CAP_GPUI_AUTO_HOTKEY", "CAP_GPUI_AUTO_CAMERA")) { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    if ($envs) { foreach ($k in $envs.Keys) { Set-Item -Path "Env:$k" -Value $envs[$k] } }
    $script:Log = Join-Path $Out "logs\$name"
    $script:Cap = Start-Process -FilePath $exe -RedirectStandardOutput "$($script:Log).out.log" -RedirectStandardError "$($script:Log).err.log" -PassThru
}
function Stop-Cap {
    if ($script:Cap -and -not $script:Cap.HasExited) { try { $script:Cap.Kill() } catch {}; Start-Sleep -Milliseconds 500 }
    if ($script:Prof -and (Test-Path $script:Prof)) { Remove-Item -Recurse -Force $script:Prof -ErrorAction SilentlyContinue }
}
function Overlay-Count { if (-not $script:Cap -or $script:Cap.HasExited) { return 0 }; return [R3]::CountBig($script:Cap.Id, $SW - 2, $SH - 60) }
function Wait-Overlay([int]$ms) {
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt $ms) { if ((Overlay-Count) -gt 0) { return $true }; Start-Sleep -Milliseconds 60 }
    return $false
}
function Cap-Kinds { & $Python -I (Join-Path $Scripts "capmeta.py") "$($script:Prof)\recordings" "$($script:Prof)\screenshots" "$($script:Prof)\data\screenshots" }
function Png-Count { @(Get-ChildItem -Path "$($script:Prof)" -Recurse -Filter *.png -ErrorAction SilentlyContinue | Where-Object { $_.Name -notmatch 'thumb' }).Count }
function Newest-Png { Get-ChildItem -Path "$($script:Prof)" -Recurse -Filter *.png -ErrorAction SilentlyContinue | Where-Object { $_.Name -notmatch 'thumb' } | Sort-Object LastWriteTime -Descending | Select-Object -First 1 }
function Start-Lines([int]$n) {
    $files = @("$($script:Log).out.log", "$($script:Log).err.log") + @(Get-ChildItem "$($script:Prof)\logs" -File -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName })
    $pat = 'taking a screenshot|screenshot captured|screenshot capture failed|unavailable|Quick Capture records|All-In-One opened|start(ing)? (a )?recording|recording started|studio recording|instant recording|mode=|refusing unavailable|sign.?in|countdown|screenshot (saved|taken)|too small'
    $hits = foreach ($f in $files) { if (Test-Path $f) { Select-String -Path $f -Pattern $pat -ErrorAction SilentlyContinue | Where-Object { $_.Line -notmatch 'hotkey' } | ForEach-Object { ($_.Line -replace "\x1b\[[0-9;]*m", '') } } }
    $sel = @($hits | Select-Object -Last $n | ForEach-Object { if ($_.Length -gt 200) { $_.Substring(0, 200) } else { $_ } })
    return (($sel -join ' ') -replace '\|', '/')
}

# Proof header.
$Table = Join-Path $Out "table-$Pr-win.md"
$hdr = @("### proof header (PR #$Pr Windows)", "- runner hostname: $(hostname)", "- probe commit HEAD: $(git -C $env:GITHUB_WORKSPACE rev-parse HEAD)")
foreach ($k in @("base", "head")) { $f = Join-Path $StampDir "$k.txt"; if (Test-Path $f) { $hdr += (Get-Content $f | ForEach-Object { "- $_" }) } }
foreach ($k in @("base", "head")) { $exe = if ($k -eq "base") { $BaseBin } else { $HeadBin }; $hdr += "- runner copy sha256 ${k}: $((Get-FileHash $exe -Algorithm SHA256).Hash.ToLower())" }
$hdr += "- screen: ${SW}x${SH} px, monitors: $Monitors"
$hdr += "- serverUrl in every store: $ServerUrl"
$hdr += ""
$hdr | Set-Content -Path $Table -Encoding UTF8
function Row([string[]]$cells) { Add-Content -Path $Table -Value ("| " + ($cells -join " | ") + " |") -Encoding UTF8 }
$Builds = @(@("base", $BaseBin), @("head", $HeadBin))

if ($Pr -eq "5247") {
    foreach ($w in @("white", "black", "photo")) { & $Python -I (Join-Path $Scripts "pix.py") wallpaper $w $SW $SH "$Out\.wall\$w.bmp" }
    Add-Content $Table "| build | wallpaper | case | lang | theme | overlay up | still |"
    Add-Content $Table "|---|---|---|---|---|---|---|"
    $TT = "R3 Target Window"
    function Run-Case([string]$b, [string]$exe, [string]$wall, [string]$kase, [string]$lang, [string]$theme) {
        $name = "5247-win-$wall-$kase-$lang-$theme"
        $envs = @{}; $gx = ""
        switch ($kase) {
            "display" { $envs.CAP_GPUI_AUTO_OVERLAY = "display" }
            "window" { $envs.CAP_GPUI_AUTO_OVERLAY = "window"; $envs.CAP_GPUI_AUTO_WINDOW = $TT; Target-Up $TT ([int]($SW * 0.2)) ([int]($SH * 0.18)) ([int]($SW * 0.55)) ([int]($SH * 0.6)) }
            "window-small-focus" { $envs.CAP_GPUI_AUTO_OVERLAY = "window"; $envs.CAP_GPUI_AUTO_WINDOW = $TT; $gx = '"windowCaptureStyle":"focusedWindow"'; Target-Up $TT ([int]($SW * 0.38)) ([int]($SH * 0.36)) 360 240 }
            "area" { $envs.CAP_GPUI_AUTO_OVERLAY = "area" }
            "camera" { $envs.CAP_GPUI_AUTO_OVERLAY = "camera" }
            "audio" { $envs.CAP_GPUI_AUTO_OVERLAY = "audio" }
        }
        [R3]::Move(40, $SH - 40)
        Start-Cap $exe "$name-$b" $theme $lang "studio" $gx "" $envs
        $up = Wait-Overlay 15000
        Start-Sleep -Milliseconds 3500
        [R3]::Move(40, $SH - 40)
        Start-Sleep -Milliseconds 600
        Shot "$Out\stills\$name-$b.png"
        $cnt = Overlay-Count
        Stop-Cap
        if ($kase -like "window*") { Target-Down }
        Row @($b, $wall, $kase, $lang, $theme, "up=$up count=$cnt", "stills/$name-$b.png")
    }
    function Pair-Case([string]$wall, [string]$kase, [string]$lang, [string]$theme) {
        $n = "5247-win-$wall-$kase-$lang-$theme"
        if ((Test-Path "$Out\stills\$n-base.png") -and (Test-Path "$Out\stills\$n-head.png")) {
            & $Python -I (Join-Path $Scripts "pix.py") pair "$Out\stills\$n-base.png" "$Out\stills\$n-head.png" "$Out\pairs\PAIR-$n.png" "$wall / $kase / $lang / $theme"
        }
    }
    foreach ($wall in @("white", "black", "photo")) {
        Set-Wall "$Out\.wall\$wall.bmp"
        $theme = if ($wall -eq "white") { "light" } else { "dark" }
        foreach ($kase in @("display", "window", "window-small-focus", "area", "camera", "audio")) {
            foreach ($bb in $Builds) { Run-Case $bb[0] $bb[1] $wall $kase "en" $theme }
            Pair-Case $wall $kase "en" $theme
        }
        if ($wall -eq "photo") {
            foreach ($kase in @("camera", "audio", "display")) {
                foreach ($bb in $Builds) { Run-Case $bb[0] $bb[1] $wall $kase "en" "light" }
                Pair-Case $wall $kase "en" "light"
            }
            foreach ($lang in @("de", "hi")) {
                foreach ($kase in @("display", "window", "window-small-focus", "area", "camera", "audio")) {
                    foreach ($bb in $Builds) { Run-Case $bb[0] $bb[1] $wall $kase $lang "dark" }
                    Pair-Case $wall $kase $lang "dark"
                }
            }
        }
    }
    if ($Monitors -lt 2) { Add-Content $Table "`nSecond display: NOT RUN. The hosted Windows VM has $Monitors monitor and no virtual display driver." }
    Get-Content $Table
    exit 0
}

# ---- PR #5253 ----
$Back = "#7a3fb0"
$bmp = New-Object System.Drawing.Bitmap($SW, $SH)
$g = [System.Drawing.Graphics]::FromImage($bmp); $g.Clear([System.Drawing.Color]::FromArgb(0x7a, 0x3f, 0xb0)); $g.Dispose()
$bmp.Save("$Out\.wall\solid.bmp", [System.Drawing.Imaging.ImageFormat]::Bmp); $bmp.Dispose()
Set-Wall "$Out\.wall\solid.bmp"
$Desk = [Environment]::GetFolderPath("Desktop")
1..4 | ForEach-Object { Set-Content -Path (Join-Path $Desk "r3-proof-icon-$_.txt") -Value "x" }
Start-Sleep -Seconds 2

$TT = "R3 Quick Target"
$TX = [int]($SW * 0.04); $TY = [int]($SH * 0.18); $TW = [int]($SW * 0.36); $TH = [int]($SH * 0.42)
$TCX = $TX + [int]($TW / 2); $TCY = $TY + [int]($TH / 2)
# Icons: Explorer lays them out down the left edge.
$ICX = 0; $ICY = 0; $ICW = [int]($SW * 0.09); $ICH = [int]($SH * 0.5)
$AX0 = [int]($SW * 0.5); $AY0 = [int]($SH * 0.4); $AX1 = [int]($SW * 0.85); $AY1 = [int]($SH * 0.8)

Add-Content $Table "- Quick Capture opens with the real global shortcut Ctrl+Alt+Shift+Q (SendInput); 'open=harness' marks the CAP_GPUI_AUTO_HOTKEY fallback"
Add-Content $Table "- Stop uses the real global shortcut Ctrl+Alt+Shift+S"
Add-Content $Table ""
Add-Content $Table "| build | row | result | evidence | stills |"
Add-Content $Table "|---|---|---|---|---|"

$script:Opened = ""
function Open-QC { [R3]::Key(0x51, $true, $true, $true); if (Wait-Overlay 9000) { $script:Opened = "key"; Start-Sleep -Milliseconds 1200; return $true }; $script:Opened = "failed"; return $false }
function Launch-QC([string]$exe, [string]$name, [string]$theme, [string]$lang, [string]$mode, [string]$gx, [string]$tx, [hashtable]$envs) {
    Start-Cap $exe $name $theme $lang $mode $gx $tx $envs
    Start-Sleep -Seconds 6
    if (Open-QC) { return }
    Stop-Cap
    $e2 = @{ CAP_GPUI_AUTO_HOTKEY = "screenshotAllInOne" }
    if ($envs) { foreach ($k in $envs.Keys) { $e2[$k] = $envs[$k] } }
    Start-Cap $exe $name $theme $lang $mode $gx $tx $e2
    if (Wait-Overlay 12000) { $script:Opened = "harness"; Start-Sleep -Milliseconds 1200 } else { $script:Opened = "failed" }
}
function Stop-Rec { [R3]::Key(0x53, $true, $true, $true); Start-Sleep -Seconds 7 }
function Seg([string]$png, [string]$label) {
    $hit = Ocr-Word $png $label ([int]($SH / 2))
    if ($hit) { return $hit }
    $off = @{ "Screenshot" = -266; "Studio" = -195; "Instant" = -123 }
    if ($off.ContainsKey($label)) { return "$([int]($SW / 2) + $off[$label]) 75" }
    return ""
}
function Icon-Off([string]$png) { return (& $Python -I (Join-Path $Scripts "pix.py") offcolor $png $Back $ICX $ICY $ICW $ICH 1) }

# Rows 1-3: click result per mode; Instant is the signed-out guard.
foreach ($mode in @("screenshot", "studio", "instant")) {
    foreach ($bb in $Builds) {
        $b = $bb[0]; $name = "r1-click-$mode"
        Target-Up $TT $TX $TY $TW $TH
        Launch-QC $bb[1] "$name-$b" "dark" "en" $mode "" "" $null
        [R3]::Move($SW - 80, $SH - 80); Start-Sleep -Milliseconds 600
        Shot "$Out\stills\5253-win-$name-open-$b.png"
        $signin = Ocr-Line "$Out\stills\5253-win-$name-open-$b.png" "Sign in"
        [R3]::Click($TCX, $TCY); Start-Sleep -Milliseconds 3500
        Shot "$Out\stills\5253-win-$name-after-$b.png"
        $ov = Overlay-Count; $lines = Start-Lines 6
        if ($mode -ne "screenshot") { Stop-Rec }
        Row @($b, "click window in $mode (open=$($script:Opened))", "caps=$(Cap-Kinds) overlays_after_click=$ov signin_button=$([bool]$signin)", $lines, "stills/5253-win-$name-open-$b.png, stills/5253-win-$name-after-$b.png")
        Stop-Cap; Target-Down
    }
}

# Row 4: Studio -> Screenshot in place with a card and desktop icons; freeze off and on.
foreach ($freeze in @("false", "true")) {
    foreach ($bb in $Builds) {
        $b = $bb[0]; $name = "r4-switch-shot-freeze-$freeze"
        Target-Up $TT $TX $TY $TW $TH
        $gx = '"hideDesktopIconsWhileCapturing":true'; $tx = "`"screenshotCapture`":{`"freezeScreen`":$freeze}"
        Launch-QC $bb[1] "$name-$b" "dark" "en" "screenshot" $gx $tx $null
        [R3]::Click($TCX, $TCY); Start-Sleep -Seconds 4
        Target-Down; Start-Sleep -Seconds 1
        [R3]::Windows($script:Cap.Id) | Set-Content "$Out\logs\$name-$b-windows-before.txt"
        Shot "$Out\stills\5253-win-$name-card-and-icons-$b.png"
        $iconsBefore = Icon-Off "$Out\stills\5253-win-$name-card-and-icons-$b.png"
        $card = Get-Content "$Out\logs\$name-$b-windows-before.txt" | ForEach-Object { if ($_ -match 'rect=(-?\d+),(-?\d+),(\d+),(\d+)') { $w = [int]$Matches[3]; $h = [int]$Matches[4]; if ($w -ge 120 -and $w -le 600 -and $h -ge 80 -and $h -le 600) { "$($Matches[1]) $($Matches[2]) $w $h" } } } | Select-Object -First 1
        $null = Open-QC; $o2 = $script:Opened
        Shot "$Out\.tools\q.png"; $s = Seg "$Out\.tools\q.png" "Studio"; ClickXY $s; Start-Sleep -Milliseconds 900
        Shot "$Out\.tools\q.png"; $c = Seg "$Out\.tools\q.png" "Screenshot"; ClickXY $c; Start-Sleep -Milliseconds 1200
        Shot "$Out\stills\5253-win-$name-back-to-shot-$b.png"
        $before = Png-Count
        [R3]::Drag(6, 6, $SW - 6, $SH - 6); Start-Sleep -Milliseconds 800
        [R3]::Key(0x0D, $false, $false, $false); Start-Sleep -Seconds 4
        $after = Png-Count; $saved = Newest-Png
        $leakI = "n/a"; $leakC = "n/a"
        if ($saved) {
            Copy-Item $saved.FullName "$Out\stills\5253-win-$name-SAVED-SHOT-$b.png"
            $pw = & $Python -I -c "import sys;from PIL import Image;print(Image.open(sys.argv[1]).width)" $saved.FullName
            $scale = [math]::Round([double]$pw / $SW, 3)
            $leakI = & $Python -I (Join-Path $Scripts "pix.py") offcolor $saved.FullName $Back $ICX $ICY ([Math]::Min($ICW, $SW - 12)) $ICH $scale
            if ($card) { $p = $card -split ' '; $leakC = & $Python -I (Join-Path $Scripts "pix.py") offcolor $saved.FullName $Back ([int]$p[0] - 6) ([int]$p[1] - 6) $p[2] $p[3] $scale }
        }
        Row @($b, "studio->screenshot in place, freeze=$freeze (open=$($script:Opened)/$o2)", "studio_seg=$s shot_seg=$c pngs $before->$after", "icons_visible_before=$iconsBefore iconlist=$([R3]::IconList()) card=$card / in saved shot: icon_region_off=$leakI card_region_off=$leakC", "stills/5253-win-$name-card-and-icons-$b.png, stills/5253-win-$name-back-to-shot-$b.png, stills/5253-win-$name-SAVED-SHOT-$b.png")
        Stop-Cap
    }
}

# Row 5: countdown + cancel.
foreach ($bb in $Builds) {
    $b = $bb[0]; $name = "r5-countdown-cancel"
    Target-Up $TT $TX $TY $TW $TH
    Launch-QC $bb[1] "$name-$b" "dark" "en" "studio" '"recordingCountdown":3' "" $null
    [R3]::Click($TCX, $TCY); Start-Sleep -Milliseconds 1000
    Shot "$Out\stills\5253-win-$name-countdown-$b.png"
    [R3]::Key(0x1B, $false, $false, $false); Start-Sleep -Seconds 5
    Shot "$Out\stills\5253-win-$name-after-esc-$b.png"
    Row @($b, "countdown 3 + Esc (open=$($script:Opened))", "caps=$(Cap-Kinds) overlays=$(Overlay-Count)", (Start-Lines 6), "stills/5253-win-$name-countdown-$b.png, stills/5253-win-$name-after-esc-$b.png")
    Stop-Cap; Target-Down
}

# Row 6: Esc before click.
foreach ($bb in $Builds) {
    $b = $bb[0]; $name = "r6-esc-before-click"
    Launch-QC $bb[1] "$name-$b" "dark" "en" "studio" "" "" $null
    [R3]::Key(0x1B, $false, $false, $false); Start-Sleep -Seconds 4
    Shot "$Out\stills\5253-win-$name-$b.png"
    Row @($b, "Esc before click, Studio (open=$($script:Opened))", "caps=$(Cap-Kinds) overlays=$(Overlay-Count)", (Start-Lines 4), "stills/5253-win-$name-$b.png")
    Stop-Cap
}

# Row 7: under 150x150.
foreach ($bb in $Builds) {
    $b = $bb[0]; $name = "r7-small-selection"
    Launch-QC $bb[1] "$name-$b" "dark" "en" "studio" "" "" $null
    [R3]::Drag($AX0, $AY0, $AX0 + 100, $AY0 + 100); Start-Sleep -Milliseconds 1000
    Shot "$Out\stills\5253-win-$name-drawn-$b.png"
    [R3]::Key(0x0D, $false, $false, $false); Start-Sleep -Milliseconds 2500
    Shot "$Out\stills\5253-win-$name-after-enter-$b.png"
    $fb = Ocr-Line "$Out\stills\5253-win-$name-after-enter-$b.png" "small"
    if (-not $fb) { $fb = Ocr-Line "$Out\stills\5253-win-$name-after-enter-$b.png" "Minimum" }
    Row @($b, "100x100 selection + Enter, Studio (open=$($script:Opened))", "caps=$(Cap-Kinds) overlays=$(Overlay-Count) feedback='$fb'", (Start-Lines 4), "stills/5253-win-$name-drawn-$b.png, stills/5253-win-$name-after-enter-$b.png")
    Stop-Cap
}

# Row 8: switch then Enter at once.
foreach ($dir in @(@("instant", "Studio"), @("studio", "Instant"))) {
    foreach ($bb in $Builds) {
        $b = $bb[0]; $name = "r8-switch-$($dir[0])-to-$($dir[1])"
        Launch-QC $bb[1] "$name-$b" "dark" "en" $dir[0] "" "" $null
        [R3]::Drag($AX0, $AY0, $AX1, $AY1); Start-Sleep -Milliseconds 900
        Shot "$Out\stills\5253-win-$name-selected-$b.png"
        $s = Seg "$Out\stills\5253-win-$name-selected-$b.png" $dir[1]; ClickXY $s
        [R3]::Key(0x0D, $false, $false, $false); Start-Sleep -Seconds 4
        Shot "$Out\stills\5253-win-$name-after-record-$b.png"
        $lines = Start-Lines 8
        Stop-Rec
        Row @($b, "$($dir[0]) -> $($dir[1]) then Enter at once (open=$($script:Opened))", "segment=$s caps=$(Cap-Kinds)", $lines, "stills/5253-win-$name-selected-$b.png, stills/5253-win-$name-after-record-$b.png")
        Stop-Cap
    }
}

# Row 9: picker stills and the anchored pointer.
foreach ($theme in @("light", "dark")) {
    foreach ($lang in @("en", "de", "hi")) {
        foreach ($bb in $Builds) {
            $b = $bb[0]; $name = "r9-picker-$theme-$lang"
            Launch-QC $bb[1] "$name-$b" $theme $lang "studio" "" "" $null
            [R3]::Move([int]($SW / 2), $SH - 100); Start-Sleep -Milliseconds 600
            Shot "$Out\stills\5253-win-$name-$b.png"
            Row @($b, "picker still $theme/$lang (open=$($script:Opened))", "-", "-", "stills/5253-win-$name-$b.png")
            Stop-Cap
        }
    }
}
foreach ($bb in $Builds) {
    $b = $bb[0]; $name = "r9-anchor"
    Launch-QC $bb[1] "$name-$b" "dark" "en" "studio" "" "" $null
    Shot "$Out\.tools\a0.png"; $res = ""
    foreach ($to in @("Screenshot", "Instant", "Studio")) {
        $xy = Seg "$Out\.tools\a0.png" $to
        if (-not $xy) { $res += " ${to}:not-found"; continue }
        ClickXY $xy; Start-Sleep -Milliseconds 900
        Shot "$Out\.tools\a1.png"
        $xy2 = Seg "$Out\.tools\a1.png" $to
        $d = "n/a"
        if ($xy2) { $p1 = $xy -split ' '; $p2 = $xy2 -split ' '; $d = "$([int]$p2[0] - [int]$p1[0]),$([int]$p2[1] - [int]$p1[1])" }
        Copy-Item "$Out\.tools\a1.png" "$Out\stills\5253-win-$name-after-$to-$b.png"
        Copy-Item "$Out\.tools\a1.png" "$Out\.tools\a0.png" -Force
        $res += " ${to}:moved=$d"
    }
    Row @($b, "pointer stays on the clicked segment (open=$($script:Opened))", "label shift under pointer (x,y px):$res", "0,0 or within 2 px = anchored", "stills/5253-win-$name-after-*-$b.png")
    Stop-Cap
}

# New row 2: Studio -> Screenshot -> Studio -> record + stop.
foreach ($bb in $Builds) {
    $b = $bb[0]; $name = "n2-roundtrip-record"
    Target-Up $TT $TX $TY $TW $TH
    Launch-QC $bb[1] "$name-$b" "dark" "en" "screenshot" "" "" $null
    [R3]::Click($TCX, $TCY); Start-Sleep -Seconds 4
    Target-Down
    Shot "$Out\stills\5253-win-$name-before-$b.png"
    $wb = @([R3]::Windows($script:Cap.Id) -split "`n" | Where-Object { $_ }).Count
    $null = Open-QC
    foreach ($to in @("Studio", "Screenshot", "Studio")) { Shot "$Out\.tools\q.png"; ClickXY (Seg "$Out\.tools\q.png" $to); Start-Sleep -Milliseconds 900 }
    [R3]::Drag($AX0, $AY0, $AX1, $AY1); Start-Sleep -Milliseconds 800
    [R3]::Key(0x0D, $false, $false, $false); Start-Sleep -Seconds 5
    Shot "$Out\stills\5253-win-$name-recording-$b.png"
    Stop-Rec; Start-Sleep -Seconds 3
    Shot "$Out\stills\5253-win-$name-after-stop-$b.png"
    [R3]::Windows($script:Cap.Id) | Set-Content "$Out\logs\$name-$b-windows-after.txt"
    $wa = @(Get-Content "$Out\logs\$name-$b-windows-after.txt" | Where-Object { $_ }).Count
    Row @($b, "Studio->Shot->Studio->record+stop (open=$($script:Opened))", "caps=$(Cap-Kinds) cap windows before=$wb after=$wa", (Start-Lines 6), "stills/5253-win-$name-before-$b.png, stills/5253-win-$name-after-stop-$b.png")
    Stop-Cap
}

# New row 3: hide desktop icons on; icons come back each time.
function Icon-State { Shot "$Out\.tools\ic.png"; return "$(Icon-Off "$Out\.tools\ic.png")/$([R3]::IconList())" }
foreach ($bb in $Builds) {
    $b = $bb[0]; $name = "n3-icons-return"
    $res = "baseline=$(Icon-State)"
    Launch-QC $bb[1] "$name-$b" "dark" "en" "screenshot" '"hideDesktopIconsWhileCapturing":true' "" $null
    $res += " open_shot=$(Icon-State)"
    Shot "$Out\.tools\q.png"; ClickXY (Seg "$Out\.tools\q.png" "Studio"); Start-Sleep -Seconds 1
    $res += " in_studio=$(Icon-State)"
    [R3]::Key(0x1B, $false, $false, $false); Start-Sleep -Milliseconds 2500
    $res += " after_esc=$(Icon-State)"
    Shot "$Out\stills\5253-win-$name-after-esc-$b.png"
    Target-Up $TT $TX $TY $TW $TH
    $null = Open-QC
    Shot "$Out\.tools\q.png"; ClickXY (Seg "$Out\.tools\q.png" "Screenshot"); Start-Sleep -Seconds 1
    [R3]::Click($TCX, $TCY); Start-Sleep -Seconds 4
    Target-Down
    $res += " after_capture=$(Icon-State)"
    Shot "$Out\stills\5253-win-$name-after-capture-$b.png"
    $null = Open-QC
    $res += " open_again=$(Icon-State)"
    # Quit: close the process the way the OS asks an app to quit.
    try { $null = $script:Cap.CloseMainWindow() } catch {}
    Start-Sleep -Seconds 3
    $alive = -not $script:Cap.HasExited
    Stop-Cap; Start-Sleep -Milliseconds 1500
    $res += " after_quit(close alive=$alive)=$(Icon-State)"
    Shot "$Out\stills\5253-win-$name-after-quit-$b.png"
    Row @($b, "hide icons on: Esc / capture / quit (open=$($script:Opened))", "icon region off-backdrop share/iconlist: $res", "icons shown when share matches baseline and list visible", "stills/5253-win-$name-after-esc-$b.png, -after-capture-, -after-quit-")
}

# New row 4: the clicked window closes before Record.
foreach ($variant in @("window-key", "countdown")) {
    foreach ($bb in $Builds) {
        $b = $bb[0]; $name = "n4-window-gone-$variant"
        $gx = ""; if ($variant -eq "countdown") { $gx = '"recordingCountdown":3' }
        Target-Up $TT $TX $TY $TW $TH
        Launch-QC $bb[1] "$name-$b" "dark" "en" "studio" $gx "" $null
        if ($variant -eq "window-key") {
            [R3]::Key(0x57, $false, $false, $false); Start-Sleep -Milliseconds 800
            [R3]::Move($TCX, $TCY); Start-Sleep -Milliseconds 800
            Target-Down; Start-Sleep -Milliseconds 800
            [R3]::Click($TCX, $TCY)
        } else {
            [R3]::Click($TCX, $TCY); Start-Sleep -Milliseconds 600
            Target-Down
        }
        Start-Sleep -Seconds 5
        Shot "$Out\stills\5253-win-$name-$b.png"
        Row @($b, "Studio, window closed before Record ($variant, open=$($script:Opened))", "caps=$(Cap-Kinds) overlays=$(Overlay-Count)", (Start-Lines 6), "stills/5253-win-$name-$b.png")
        Stop-Rec
        Stop-Cap
    }
}

Add-Content $Table "`nNew row 1 (camera above the dim) is macOS only by request."
Get-ChildItem $Desk -Filter "r3-proof-icon-*.txt" | Remove-Item -Force
Get-Content $Table
exit 0
