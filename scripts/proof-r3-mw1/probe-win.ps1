param(
    [string]$Pr = "",
    [string]$BaseExe = "",
    [string]$HeadExe = "",
    [string]$BaseSha = "",
    [string]$HeadSha = "",
    [string]$OutDir = "",
    [switch]$CheckOnly
)

$ErrorActionPreference = "Continue"
Add-Type -AssemblyName System.Drawing

$src = @'
using System;
using System.Runtime.InteropServices;
using System.Text;

public static class R3Win {
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr value);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc f, IntPtr l);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool BringWindowToTop(IntPtr h);
    [DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, int data, UIntPtr extra);
    [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint f, UIntPtr extra);
    [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int attr, out RECT r, int size);

    public delegate bool EnumWindowsProc(IntPtr h, IntPtr l);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }

    public static void InitDpi() {
        try { SetProcessDpiAwarenessContext((IntPtr)(-4)); } catch { }
        try { SetProcessDPIAware(); } catch { }
    }

    public static string Title(IntPtr h) {
        var sb = new StringBuilder(256);
        GetWindowText(h, sb, sb.Capacity);
        return sb.ToString();
    }

    public static RECT Visible(IntPtr h) {
        RECT r;
        if (DwmGetWindowAttribute(h, 9, out r, Marshal.SizeOf(typeof(RECT))) != 0) GetWindowRect(h, out r);
        return r;
    }

    public static IntPtr Find(int pid, string title, int minW, int maxW, int minH, int maxH) {
        IntPtr best = IntPtr.Zero;
        int bestArea = 0;
        EnumWindows((h, l) => {
            if (!IsWindowVisible(h)) return true;
            uint wpid; GetWindowThreadProcessId(h, out wpid);
            if ((int)wpid != pid) return true;
            if (title != "*" && Title(h) != title) return true;
            RECT r = Visible(h);
            int w = r.Right - r.Left, hh = r.Bottom - r.Top;
            if (w < minW || w > maxW || hh < minH || hh > maxH) return true;
            if (w * hh > bestArea) { bestArea = w * hh; best = h; }
            return true;
        }, IntPtr.Zero);
        return best;
    }

    public static string List(int pid) {
        var sb = new StringBuilder();
        EnumWindows((h, l) => {
            uint wpid; GetWindowThreadProcessId(h, out wpid);
            if ((int)wpid != pid || !IsWindowVisible(h)) return true;
            RECT r = Visible(h);
            sb.AppendFormat("{0} {1} {2} {3} {4} \"{5}\"\n", h, r.Left, r.Top, r.Right - r.Left, r.Bottom - r.Top, Title(h));
            return true;
        }, IntPtr.Zero);
        return sb.ToString();
    }

    public static void Front(IntPtr h) {
        keybd_event(0x12, 0, 0, UIntPtr.Zero);
        keybd_event(0x12, 0, 2, UIntPtr.Zero);
        SetForegroundWindow(h);
        BringWindowToTop(h);
    }

    public static string Resize(IntPtr h, int x, int y, int w, int hh) {
        for (int i = 0; i < 3; i++) {
            SetWindowPos(h, IntPtr.Zero, x, y, w, hh, 0x0040);
            System.Threading.Thread.Sleep(300);
        }
        RECT r = Visible(h);
        return string.Format("{0}x{1}", r.Right - r.Left, r.Bottom - r.Top);
    }

    public static void Click(int x, int y) {
        SetCursorPos(x, y);
        System.Threading.Thread.Sleep(80);
        mouse_event(0x0002, 0, 0, 0, UIntPtr.Zero);
        System.Threading.Thread.Sleep(50);
        mouse_event(0x0004, 0, 0, 0, UIntPtr.Zero);
    }

    public static void Wheel(int x, int y, int notches) {
        SetCursorPos(x, y);
        System.Threading.Thread.Sleep(100);
        int sign = notches >= 0 ? -1 : 1;
        for (int i = 0; i < Math.Abs(notches); i++) {
            mouse_event(0x0800, 0, 0, sign * 120, UIntPtr.Zero);
            System.Threading.Thread.Sleep(30);
        }
    }

    public static void Key(byte vk) {
        keybd_event(vk, 0, 0, UIntPtr.Zero);
        System.Threading.Thread.Sleep(50);
        keybd_event(vk, 0, 2, UIntPtr.Zero);
    }
}
'@
Add-Type -TypeDefinition $src
[R3Win]::InitDpi()

if ($CheckOnly) {
    $b = New-Object System.Drawing.Bitmap(8, 8); $b.Dispose()
    Write-Host "PREFLIGHT_OK"
    exit 0
}

$Scripts = $PSScriptRoot
$T = Join-Path $Scripts "tools.py"
$OcrPs = Join-Path $Scripts "ocr-win.ps1"
$Py = "python"
New-Item -ItemType Directory -Force -Path $OutDir, "$OutDir\logs", "$OutDir\profs" | Out-Null
$Out = (Resolve-Path $OutDir).Path
$Bins = @{ base = (Resolve-Path $BaseExe).Path; head = (Resolve-Path $HeadExe).Path }
$SW = [R3Win]::GetSystemMetrics(0); $SH = [R3Win]::GetSystemMetrics(1)
$Tall = [Math]::Min(860, $SH - 70)
$Table = Join-Path $Out "win-$Pr-table.txt"
$script:Fails = 0

$porcelain = (git -C $env:GITHUB_WORKSPACE status --porcelain 2>$null) -join "`n"
$hdr = @(
    "PR #$Pr Windows real-app proof (base vs head)",
    "hostname: $(hostname)",
    "probe HEAD: $(git -C $env:GITHUB_WORKSPACE rev-parse HEAD)",
    "probe git status --porcelain: $(if ([string]::IsNullOrWhiteSpace($porcelain)) { 'clean' } else { 'DIRTY' })",
    "base: $BaseSha sha256=$((Get-FileHash $Bins.base -Algorithm SHA256).Hash.ToLower())",
    "head: $HeadSha sha256=$((Get-FileHash $Bins.head -Algorithm SHA256).Hash.ToLower())"
)
$bh = Join-Path (Split-Path $Bins.head) "build-header.txt"
if (Test-Path $bh) { foreach ($l in Get-Content $bh) { $hdr += "build: $l" } }
$hdr += "screen: ${SW}x${SH}  serverUrl=http://127.0.0.1:9 in every profile store"
$hdr += ""
$hdr += ("| {0,-34} | {1,-96} | {2,-7} |" -f "row", "details", "status")
$hdr += "|------------------------------------|--------------------------------------------------------------------------------------------------|---------|"
if (-not [string]::IsNullOrWhiteSpace($porcelain)) { $hdr = $hdr[0..3] + ($porcelain -split "`n" | ForEach-Object { "  $_" }) + $hdr[4..($hdr.Count - 1)] }
Set-Content -Path $Table -Value $hdr -Encoding UTF8

function Log-Row([string]$Row, [string]$Details, [string]$Status) {
    $line = "| {0,-34} | {1,-96} | {2,-7} |" -f $Row, $Details, $Status
    Write-Host $line
    Add-Content -Path $Table -Value $line -Encoding UTF8
    if ($Status -eq "FAIL") { $script:Fails++ }
}

$script:OcrState = "unknown"
function Ocr([string]$Png) {
    $lines = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $OcrPs -Path $Png 2>&1
    $items = @()
    foreach ($l in $lines) {
        $s = "$l"
        if ($s.StartsWith("OCR_UNAVAILABLE")) { $script:OcrState = $s; return @() }
        if ($s -match '^(\d+) (\d+) (\d+) (\d+) (.*)$') {
            $items += [pscustomobject]@{ X = [int]$Matches[1]; Y = [int]$Matches[2]; W = [int]$Matches[3]; H = [int]$Matches[4]; Text = $Matches[5] }
        }
    }
    $script:OcrState = "ok"
    return $items
}

function Ocr-Has([string]$Png, [string]$Query) {
    @(Ocr $Png | Where-Object { $_.Text.ToLower().Contains($Query.ToLower()) }).Count
}

# Returns screen point of the word(s) matching Query, or $null.
function Find-Text([string]$Png, [IntPtr]$H, [string]$Query, [double]$MinRelY = 0.0) {
    $r = [R3Win]::Visible($H)
    $img = [System.Drawing.Image]::FromFile($Png); $ih = $img.Height; $img.Dispose()
    $hit = Ocr $Png | Where-Object { $_.Text.ToLower().Contains($Query.ToLower()) -and (($_.Y + $_.H / 2) / $ih) -ge $MinRelY } | Select-Object -First 1
    if ($null -eq $hit) { return $null }
    $x = $hit.X + [int]($hit.W / 2)
    if ($hit.Text.Length -gt $Query.Length) {
        $i = $hit.Text.ToLower().IndexOf($Query.ToLower())
        $x = $hit.X + [int]($hit.W * (($i + $Query.Length / 2) / $hit.Text.Length))
    }
    return @(($r.Left + $x), ($r.Top + $hit.Y + [int]($hit.H / 2)))
}

function Cap([IntPtr]$H, [string]$Png) {
    $r = [R3Win]::Visible($H)
    $x1 = [Math]::Max(0, $r.Left); $y1 = [Math]::Max(0, $r.Top)
    $x2 = [Math]::Min($SW, $r.Right); $y2 = [Math]::Min($SH, $r.Bottom)
    $w = [Math]::Max(1, $x2 - $x1); $h = [Math]::Max(1, $y2 - $y1)
    $bmp = New-Object System.Drawing.Bitmap($w, $h)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($x1, $y1, 0, 0, (New-Object System.Drawing.Size($w, $h)))
    $g.Dispose()
    $bmp.Save($Png, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
}

$CapEnv = @("CAP_GPUI_APP_DATA_DIR", "CAP_GPUI_TAURI_STORE", "CAP_GPUI_RECORDINGS_DIR", "CAP_GPUI_LOG_DIR", "CAP_GPUI_NO_TRAY", "CAP_GPUI_LOCALE", "RUST_LOG",
    "CAP_GPUI_AUTO_SETTINGS", "CAP_GPUI_AUTO_NO_MIC", "CAP_GPUI_AUTO_PANEL", "CAP_GPUI_FAKE_PERMISSIONS")

$script:Seq = 0
function Launch([string]$Key, [string]$Theme, [string]$Loc, [string]$Tag, [hashtable]$Extra, [bool]$Items = $false) {
    $script:Seq++
    $prof = Join-Path $Out "profs\p$($script:Seq)"
    New-Item -ItemType Directory -Force -Path "$prof\data", "$prof\recordings", "$prof\logs" | Out-Null
    if ($Items) { & $Py $T make-screenshots "$prof\data\screenshots" }
    $store = "{`"general_settings`":{`"hasCompletedStartup`":true,`"hasCompletedOnboarding`":true,`"enableNotifications`":false,`"enableTelemetry`":false,`"recordingCountdown`":0,`"theme`":`"$Theme`",`"uiLanguage`":`"$Loc`",`"serverUrl`":`"http://127.0.0.1:9`"},`"recording_settings`":{`"mode`":`"studio`"}}"
    [System.IO.File]::WriteAllText("$prof\data\store", $store, (New-Object System.Text.UTF8Encoding($false)))
    if (-not ((Get-Content "$prof\data\store" -Raw).Contains('"serverUrl":"http://127.0.0.1:9"'))) { throw "store missing serverUrl" }
    foreach ($n in $CapEnv) { Remove-Item "Env:$n" -ErrorAction SilentlyContinue }
    $env:CAP_GPUI_APP_DATA_DIR = "$prof\data"
    $env:CAP_GPUI_TAURI_STORE = "$prof\data\store"
    $env:CAP_GPUI_RECORDINGS_DIR = "$prof\recordings"
    $env:CAP_GPUI_LOG_DIR = "$prof\logs"
    $env:CAP_GPUI_NO_TRAY = "1"
    $env:CAP_GPUI_LOCALE = $Loc
    $env:RUST_LOG = "info,cap_gpui=info"
    if ($Extra) { foreach ($k in $Extra.Keys) { Set-Item "Env:$k" $Extra[$k] } }
    $p = Start-Process -FilePath $Bins[$Key] -RedirectStandardOutput "$Out\logs\$Tag-$Key.out.log" -RedirectStandardError "$Out\logs\$Tag-$Key.err.log" -PassThru
    return @{ P = $p; Prof = $prof; Log = "$Out\logs\$Tag-$Key" }
}

function Stop-Cap($L) {
    if ($L.P -and -not $L.P.HasExited) { try { $L.P.Kill() } catch {} }
    Start-Sleep -Milliseconds 600
}

function Wait-Win($L, [string]$Title, [int]$MinW, [int]$MaxW, [int]$MinH, [int]$MaxH, [int]$TimeoutMs = 30000) {
    $sw = [Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt $TimeoutMs) {
        if ($L.P.HasExited) { return [IntPtr]::Zero }
        $h = [R3Win]::Find($L.P.Id, $Title, $MinW, $MaxW, $MinH, $MaxH)
        if ($h -ne [IntPtr]::Zero) { return $h }
        Start-Sleep -Milliseconds 100
    }
    return [IntPtr]::Zero
}

function Main-Win($L) { Wait-Win $L "*" 300 480 360 600 }

function Log-Counts($L) {
    $all = @()
    foreach ($f in @("$($L.Log).out.log", "$($L.Log).err.log") + @(Get-ChildItem "$($L.Prof)\logs" -File -ErrorAction SilentlyContinue | ForEach-Object FullName)) {
        if (Test-Path $f) { $all += Get-Content $f -ErrorAction SilentlyContinue }
    }
    $typ = @($all | Where-Object { $_ -match 'opening the notes window to type' }).Count
    $open = @($all | Where-Object { $_ -match 'opening the notes window' }).Count
    $fail = @($all | Where-Object { $_ -match 'meeting notes did not start' }).Count
    $mic = @($all | Where-Object { $_ -match ([char]::ConvertFromUtf32(0x1F3A4)) }).Count
    return "to_type=$typ open_any=$open failed=$fail mic_lines=$mic"
}

function Settings-Run([string]$Key, [string]$Page, [string]$Theme, [string]$Loc, [bool]$Items, [bool]$Scroll, [string]$Tag, [int[]]$Widths) {
    $L = Launch $Key $Theme $Loc $Tag @{ CAP_GPUI_AUTO_SETTINGS = $Page; CAP_GPUI_AUTO_NO_MIC = "1" } $Items
    $h = Wait-Win $L "Cap Settings" 500 5000 300 5000
    if ($h -eq [IntPtr]::Zero) { [R3Win]::List($L.P.Id) | Set-Content "$Out\logs\$Tag-$Key.wins.txt"; Stop-Cap $L; return }
    foreach ($w in $Widths) {
        $actual = [R3Win]::Resize($h, 8, 8, $w, $Tall)
        [R3Win]::Front($h); [R3Win]::SetCursorPos(2, $SH - 2) | Out-Null
        Start-Sleep -Milliseconds 1600
        $name = "win-$Pr-$Tag-$Key-w$w"
        Cap $h "$Out\$name.png"
        Add-Content "$Out\logs\sizes.txt" "$name actual=$actual"
        if ($Scroll) {
            $r = [R3Win]::Visible($h)
            [R3Win]::Wheel([int](($r.Left + $r.Right * 2) / 3), [int](($r.Top + $r.Bottom) / 2), 6)
            [R3Win]::SetCursorPos(2, $SH - 2) | Out-Null
            Start-Sleep -Milliseconds 1000
            Cap $h "$Out\$name-scrolled.png"
            [R3Win]::Wheel([int](($r.Left + $r.Right * 2) / 3), [int](($r.Top + $r.Bottom) / 2), -30)
            Start-Sleep -Milliseconds 500
        }
    }
    Stop-Cap $L
}

function General-Diff {
    foreach ($theme in "light", "dark") {
        foreach ($k in "base", "head") { Settings-Run $k "general" $theme "en" $false $false "general-en-$theme" @(1000) }
        $d = & $Py $T diff "$Out\win-$Pr-general-en-$theme-base-w1000.png" "$Out\win-$Pr-general-en-$theme-head-w1000.png"
        Log-Row "general-${theme}:base=head" "$d" $(if ("$d" -match ' diff_px=0 ') { "PASS" } else { "FAIL" })
    }
}

function Mode-Hover([string]$Key, [string]$Theme, [string]$Loc) {
    $L = Launch $Key $Theme $Loc "hover-$Loc-$Theme" @{ CAP_GPUI_AUTO_NO_MIC = "1" }
    $h = Main-Win $L
    if ($h -eq [IntPtr]::Zero) { Stop-Cap $L; return "nowin" }
    [R3Win]::Front($h); [R3Win]::SetCursorPos(2, $SH - 2) | Out-Null
    Start-Sleep -Milliseconds 2500
    $pre = "$Out\logs\hover-pre-$Loc-$Theme-$Key.png"
    Cap $h $pre
    $ring = & $Py $T ring $pre
    if ("$ring" -eq "none") { Stop-Cap $L; return "noring" }
    $rx, $ry = ("$ring" -split ' ')[0..1]
    $r = [R3Win]::Visible($h)
    [R3Win]::SetCursorPos($r.Left + [int]$rx, $r.Top + [int]$ry) | Out-Null
    Start-Sleep -Milliseconds 1700
    Cap $h "$Out\win-$Pr-hover-studio-$Loc-$Theme-$Key.png"
    Stop-Cap $L
    return "ring=$rx,$ry"
}

function Header-Shots([string]$Tag) {
    foreach ($k in "base", "head") {
        foreach ($theme in "light", "dark") {
            $L = Launch $k $theme "en" "header-$theme" @{ CAP_GPUI_AUTO_NO_MIC = "1" }
            $h = Main-Win $L
            if ($h -ne [IntPtr]::Zero) {
                [R3Win]::Front($h); [R3Win]::SetCursorPos(2, $SH - 2) | Out-Null
                Start-Sleep -Milliseconds 2500
                $full = "$Out\win-$Pr-main-en-$theme-$k.png"
                Cap $h $full
                $img = [System.Drawing.Image]::FromFile($full); $iw = $img.Width; $img.Dispose()
                & $Py $T crop $full "$Out\win-$Pr-header-en-$theme-$k.png" "0,0,$iw,44" | Out-Null
                $c = & $Py $T clusters $full 0 44
                Log-Row "header-$theme-${k}:icon runs" "$c" "INFO"
            } else {
                Log-Row "header-$theme-$k" "main window did not appear: $([R3Win]::List($L.P.Id))" "FAIL"
            }
            Stop-Cap $L
        }
    }
    foreach ($theme in "light", "dark") {
        $d = & $Py $T diff "$Out\win-$Pr-header-en-$theme-base.png" "$Out\win-$Pr-header-en-$theme-head.png"
        Log-Row "header-${theme}:base vs head" "$d" $(if ($Tag -eq "same") { if ("$d" -match ' diff_px=0 ') { "PASS" } else { "FAIL" } } else { "INFO" })
    }
}

function Run-5240 {
    foreach ($k in "base", "head") {
        foreach ($theme in "light", "dark") {
            Settings-Run $k "quality" $theme "en" $false $true "quality-en-$theme" @(1000)
            Settings-Run $k "quality" $theme "de" $false $true "quality-de-$theme" @(1000, 780)
            Settings-Run $k "quality" $theme "hi" $false $true "quality-hi-$theme" @(1000)
        }
    }
    $ab = (Ocr-Has "$Out\win-$Pr-quality-en-light-base-w1000.png" "automatic") + (Ocr-Has "$Out\win-$Pr-quality-en-light-base-w1000-scrolled.png" "automatic")
    $ah = (Ocr-Has "$Out\win-$Pr-quality-en-light-head-w1000.png" "automatic") + (Ocr-Has "$Out\win-$Pr-quality-en-light-head-w1000-scrolled.png" "automatic")
    Log-Row "quality:automatic-pill en" "ocr 'Automatic' base=$ab head=$ah (ocr=$($script:OcrState))" $(if ($ah -ge 1) { "PASS" } else { "CHECK" })
    foreach ($theme in "light", "dark") {
        $done = $false
        foreach ($suffix in "", "-scrolled") {
            $fb = "$Out\win-$Pr-quality-en-$theme-base-w1000$suffix.png"; $fh = "$Out\win-$Pr-quality-en-$theme-head-w1000$suffix.png"
            $b = Ocr $fb | Where-Object { $_.Text -match 'Recommended' } | Select-Object -First 1
            $hh = Ocr $fh | Where-Object { $_.Text -match 'Recommended' } | Select-Object -First 1
            if ($b -and $hh) {
                $boxB = "$($b.X - 8),$($b.Y - 6),$($b.W + 16),$($b.H + 12)"
                $boxH = "$($hh.X - 8),$($hh.Y - 6),$($b.W + 16),$($b.H + 12)"
                & $Py $T crop $fb "$Out\win-$Pr-recommended-pill-en-$theme-base.png" $boxB | Out-Null
                & $Py $T crop $fh "$Out\win-$Pr-recommended-pill-en-$theme-head.png" $boxH | Out-Null
                $d = & $Py $T diff $fb $fh $boxB $boxH
                Log-Row "recommended-pill-${theme}:base=head" "$d boxB=$boxB boxH=$boxH" $(if ("$d" -match ' diff_px=0 ') { "PASS" } else { "DIFF" })
                $done = $true; break
            }
        }
        if (-not $done) { Log-Row "recommended-pill-${theme}:base=head" "OCR did not find 'Recommended' (ocr=$($script:OcrState))" "CHECK" }
    }
    foreach ($k in "base", "head") { foreach ($theme in "light", "dark") { foreach ($loc in "en", "de", "hi") {
                $r = Mode-Hover $k $theme $loc
                Add-Content "$Out\logs\hover.txt" "hover $k $theme $loc $r"
            } } }
    $hb = Ocr-Has "$Out\win-$Pr-hover-studio-en-light-base.png" "quality in settings"
    $hh2 = Ocr-Has "$Out\win-$Pr-hover-studio-en-light-head.png" "nothing to set up"
    Log-Row "main-hover studio en copy" "base 'quality in settings'=$hb head 'Nothing to set up'=$hh2" $(if ($hh2 -ge 1) { "PASS" } else { "CHECK" })
    General-Diff
}

function Run-5243 {
    foreach ($k in "base", "head") { foreach ($theme in "light", "dark") { foreach ($loc in "en", "de", "hi") {
                Settings-Run $k "screenshots" $theme $loc $true $false "screenshots-items-$loc-$theme" @(1000, 780, 720)
                Settings-Run $k "screenshots" $theme $loc $false $false "screenshots-empty-$loc-$theme" @(1000, 780, 720)
            } } }
    $bs = Ocr-Has "$Out\win-$Pr-screenshots-items-en-light-base-w780.png" "shot alpha"
    $hs = Ocr-Has "$Out\win-$Pr-screenshots-items-en-light-head-w780.png" "shot alpha"
    Log-Row "screenshots:items listed" "en light 780 'Shot Alpha' base=$bs head=$hs (ocr=$($script:OcrState))" $(if ($hs -ge 1) { "PASS" } else { "CHECK" })
    $ih = Ocr-Has "$Out\win-$Pr-screenshots-items-en-light-head-w780.png" "import"
    $eh = Ocr-Has "$Out\win-$Pr-screenshots-empty-en-light-head-w780.png" "import"
    Log-Row "screenshots:import placement" "Import visible head items=$ih empty=$eh" $(if ($ih -ge 1 -and $eh -ge 1) { "PASS" } else { "CHECK" })
    General-Diff
}

function Open-Chevron($L, [IntPtr]$H, [string]$Pre) {
    Cap $H "$Pre-0.png"
    $pt = Find-Text "$Pre-0.png" $H "Audio" 0.3
    if ($null -eq $pt) { return "noaudio" }
    foreach ($dx in 40, 34, 46, 28, 52) {
        [R3Win]::Click($pt[0] + $dx, $pt[1])
        Start-Sleep -Milliseconds 1000
        [R3Win]::SetCursorPos(2, $SH - 2) | Out-Null
        Cap $H "$Pre-dx$dx.png"
        if ((Ocr-Has "$Pre-dx$dx.png" "no microphone") -ge 1) { return "$dx" }
        if ((Ocr-Has "$Pre-dx$dx.png" "audio only") -ge 1) { [R3Win]::Click($pt[0] + $dx, $pt[1]); Start-Sleep -Milliseconds 800 }
        else { [R3Win]::Key(0x1B); Start-Sleep -Milliseconds 600 }
    }
    return "none"
}

function Run-5244 {
    foreach ($k in "head", "base") {
        $L = Launch $k "light" "en" "chevron" @{}
        $h = Main-Win $L
        if ($h -eq [IntPtr]::Zero) { Log-Row "chevron-$k" "main window did not appear" "FAIL"; Stop-Cap $L; continue }
        [R3Win]::Front($h); [R3Win]::SetCursorPos(2, $SH - 2) | Out-Null; Start-Sleep -Milliseconds 2500
        $res = Open-Chevron $L $h "$Out\logs\chevron-$k"
        Cap $h "$Out\win-$Pr-audio-tile-en-light-$k.png"
        if ($res -match '^\d+$') {
            Copy-Item "$Out\logs\chevron-$k-dx$res.png" "$Out\win-$Pr-chevron-mic-list-en-light-$k.png"
            $pt = Find-Text "$Out\logs\chevron-$k-dx$res.png" $h "No microphone"
            if ($pt) { [R3Win]::Click($pt[0], $pt[1]); Start-Sleep -Milliseconds 1200; [R3Win]::SetCursorPos(2, $SH - 2) | Out-Null; Start-Sleep -Milliseconds 400 }
            Cap $h "$Out\win-$Pr-chevron-no-microphone-en-light-$k.png"
            $armed = Ocr-Has "$Out\win-$Pr-chevron-no-microphone-en-light-$k.png" "audio only"
            Log-Row "chevron-${k}:list, No microphone" "chevron dx=$res opened list; after No microphone 'Audio only'=$armed (hosted runner has no input device)" $(if ($k -eq "head") { if ($armed -eq 0 -and $pt) { "PASS" } else { "FAIL" } } else { "INFO" })
        } else {
            Log-Row "chevron-${k}:list" "no chevron opened the mic list ($res, ocr=$($script:OcrState))" $(if ($k -eq "base") { "PASS" } elseif ($script:OcrState -ne "ok") { "NOT RUN" } else { "FAIL" })
        }
        Stop-Cap $L
    }
    foreach ($k in "base", "head") {
        $L = Launch $k "light" "en" "microw" @{ CAP_GPUI_AUTO_PANEL = "microphone" }
        $h = Main-Win $L
        if ($h -ne [IntPtr]::Zero) {
            [R3Win]::Front($h); [R3Win]::SetCursorPos(2, $SH - 2) | Out-Null; Start-Sleep -Milliseconds 2800
            Cap $h "$Out\win-$Pr-microw-list-en-light-$k.png"
            $pt = Find-Text "$Out\win-$Pr-microw-list-en-light-$k.png" $h "No microphone"
            if ($pt) { [R3Win]::Click($pt[0], $pt[1]); Start-Sleep -Milliseconds 1200; [R3Win]::SetCursorPos(2, $SH - 2) | Out-Null; Start-Sleep -Milliseconds 400 }
            Cap $h "$Out\win-$Pr-microw-after-pick-en-light-$k.png"
            $armed = Ocr-Has "$Out\win-$Pr-microw-after-pick-en-light-$k.png" "audio only"
            Log-Row "microw-${k}:pick no arm" "picked 'No microphone'=$([int]($null -ne $pt)) 'Audio only'=$armed" $(if ($pt -and $armed -eq 0) { "PASS" } elseif (-not $pt) { "CHECK" } else { "FAIL" })
        }
        Stop-Cap $L
    }
    Log-Row "pick real mic arms (Windows)" "hosted windows-2022 has no audio input endpoint, so no device to pick" "NOT RUN"
    Header-Shots "same"
}

function Run-5245 {
    Header-Shots "moved"
    foreach ($k in "head", "base") {
        $label = if ($k -eq "head") { "Start note" } else { "Notes" }
        $L = Launch $k "light" "en" "startnote" @{}
        $h = Main-Win $L
        if ($h -eq [IntPtr]::Zero) { Log-Row "startnote-$k" "main window did not appear" "FAIL"; Stop-Cap $L; continue }
        [R3Win]::Front($h); [R3Win]::SetCursorPos(2, $SH - 2) | Out-Null; Start-Sleep -Milliseconds 2500
        Cap $h "$Out\logs\startnote-$k-pre.png"
        $pt = Find-Text "$Out\logs\startnote-$k-pre.png" $h $label 0.3
        if ($null -eq $pt) { Log-Row "startnote-$k" "label '$label' not found (ocr=$($script:OcrState))" $(if ($script:OcrState -ne "ok") { "NOT RUN" } else { "FAIL" }); Stop-Cap $L; continue }
        [R3Win]::Click($pt[0], $pt[1]); Start-Sleep -Seconds 5
        $c1 = Log-Counts $L
        $nw = Wait-Win $L "Cap Notes" 300 5000 200 5000 3000
        if ($nw -ne [IntPtr]::Zero) { Cap $nw "$Out\win-$Pr-startnote-first-notes-window-en-light-$k.png" }
        [R3Win]::Front($h); Start-Sleep -Milliseconds 400
        [R3Win]::Click($pt[0], $pt[1]); Start-Sleep -Seconds 4
        $c2 = Log-Counts $L
        Log-Row "startnote-${k}:click 1" "label='$label' notes_win=$([int]($nw -ne [IntPtr]::Zero)) $c1" "INFO"
        Log-Row "startnote-${k}:click 2 (live)" "$c2" "INFO"
        Stop-Cap $L
    }
    foreach ($k in "base", "head") {
        $L = Launch $k "light" "en" "key6" @{}
        $h = Main-Win $L
        if ($h -ne [IntPtr]::Zero) {
            [R3Win]::Front($h); Start-Sleep -Milliseconds 600
            $r = [R3Win]::Visible($h)
            [R3Win]::Click([int](($r.Left + $r.Right) / 2), $r.Top + 14); Start-Sleep -Milliseconds 600
            [R3Win]::Key(0x36); Start-Sleep -Seconds 5
            $nw = Wait-Win $L "Cap Notes" 300 5000 200 5000 3000
            if ($nw -ne [IntPtr]::Zero) { Cap $nw "$Out\win-$Pr-key6-notes-window-en-light-$k.png" }
            $c = Log-Counts $L
            Log-Row "key6-${k}:opens notes, no mic" "notes_win=$([int]($nw -ne [IntPtr]::Zero)) $c" $(if ($nw -ne [IntPtr]::Zero -and $c -match 'mic_lines=0') { "PASS" } else { "FAIL" })
        }
        Stop-Cap $L
    }
}

switch ($Pr) {
    "5240" { Run-5240 }
    "5243" { Run-5243 }
    "5244" { Run-5244 }
    "5245" { Run-5245 }
}

$n = 0; $bad = 0
foreach ($f in Get-ChildItem "$Out\win-$Pr-*.png") {
    $n++
    $res = & $Py $T blank $f.FullName
    if ("$res" -match 'blank=1') { $bad++; Add-Content "$Out\logs\blank.txt" "BLANK $($f.Name) $res" }
}
Log-Row "stills:not-blank" "stills=$n blank=$bad" $(if ($bad -eq 0 -and $n -gt 0) { "PASS" } else { "FAIL" })
Add-Content $Table ""
Add-Content $Table "FAILS=$($script:Fails) ocr=$($script:OcrState)"
if (Test-Path "$Out\logs\sizes.txt") { Add-Content $Table "window sizes:"; Get-Content "$Out\logs\sizes.txt" | ForEach-Object { Add-Content $Table "  $_" } }
Get-Content $Table
Remove-Item -Recurse -Force "$Out\profs" -ErrorAction SilentlyContinue
exit 0
