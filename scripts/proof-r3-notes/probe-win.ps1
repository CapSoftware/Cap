param(
    [Parameter(Mandatory = $true)][string]$BinRoot,
    [Parameter(Mandatory = $true)][string]$OutDir,
    [int]$N = 20,
    [string]$Only = ""
)
# Windows real-app rows: #5248 D1 (N per state), #5249 A1, #5257 A2.
$ErrorActionPreference = "Continue"
$Here = Split-Path -Parent $MyInvocation.MyCommand.Path
New-Item -ItemType Directory -Force -Path "$OutDir\stills", "$OutDir\logs", "$OutDir\tmp" | Out-Null
$Out = (Resolve-Path $OutDir).Path
$Bin = @{
    b54e7 = "$BinRoot\winbin-b54e7\cap-gpui.exe"; d7a04 = "$BinRoot\winbin-d7a04\cap-gpui.exe"
    ae2d4 = "$BinRoot\winbin-ae2d4\cap-gpui.exe"; ca6d8 = "$BinRoot\winbin-ca6d8\cap-gpui.exe"; da2db = "$BinRoot\winbin-da2db\cap-gpui.exe"
}
function Log([string]$m) { $l = "$(Get-Date -Format HH:mm:ss.fff) $m"; Write-Host $l; Add-Content "$Out\logs\probe.log" $l }

python -m pip install --quiet pillow 2>&1 | Out-Null
$Py = "python"

Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Collections.Generic;
public static class W {
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc f, IntPtr l);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr h);
    [DllImport("user32.dll")] public static extern bool IsWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT p);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowExW(IntPtr parent, IntPtr after, string cls, string title);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr SendMessageW(IntPtr h, uint msg, IntPtr w, StringBuilder l);
    [DllImport("user32.dll")] public static extern IntPtr SendMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, uint d, UIntPtr e);
    [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint f, UIntPtr e);
    [DllImport("user32.dll")] public static extern bool SystemParametersInfoW(uint a, uint p, IntPtr v, uint f);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint f);
    public delegate bool EnumWindowsProc(IntPtr h, IntPtr l);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
    public static string Title(IntPtr h) { var s = new StringBuilder(512); GetWindowTextW(h, s, 512); return s.ToString(); }
    public static List<IntPtr> Wins(int pid, string title, int minW, int maxW) {
        var list = new List<IntPtr>();
        EnumWindows((h, l) => {
            if (!IsWindowVisible(h)) return true;
            uint p; GetWindowThreadProcessId(h, out p);
            if ((int)p != pid) return true;
            RECT r; GetWindowRect(h, out r);
            int w = r.Right - r.Left;
            if (w < minW || (maxW > 0 && w > maxW)) return true;
            if (!string.IsNullOrEmpty(title) && title != "*" && Title(h) != title) return true;
            list.Add(h); return true;
        }, IntPtr.Zero);
        return list;
    }
    public static int[] Client(IntPtr h) {
        RECT r; GetClientRect(h, out r); POINT p = new POINT(); ClientToScreen(h, ref p);
        return new int[] { p.X, p.Y, r.Right - r.Left, r.Bottom - r.Top };
    }
    public static void Move(int x, int y) { SetCursorPos(x, y); }
    public static void Click(int x, int y, int n) {
        SetCursorPos(x, y); Thread.Sleep(60);
        for (int i = 0; i < n; i++) { mouse_event(2, 0, 0, 0, UIntPtr.Zero); Thread.Sleep(30); mouse_event(4, 0, 0, 0, UIntPtr.Zero); Thread.Sleep(45); }
    }
    public static void Drag(int x1, int y1, int x2, int y2) {
        SetCursorPos(x1, y1); Thread.Sleep(80); mouse_event(2, 0, 0, 0, UIntPtr.Zero); Thread.Sleep(80);
        for (int i = 1; i <= 24; i++) { SetCursorPos(x1 + (x2 - x1) * i / 24, y1 + (y2 - y1) * i / 24); Thread.Sleep(16); }
        Thread.Sleep(80); mouse_event(4, 0, 0, 0, UIntPtr.Zero); Thread.Sleep(80);
    }
    public static void Key(byte vk, bool ctrl) {
        if (ctrl) keybd_event(0x11, 0, 0, UIntPtr.Zero);
        keybd_event(vk, 0, 0, UIntPtr.Zero); Thread.Sleep(25); keybd_event(vk, 0, 2, UIntPtr.Zero);
        if (ctrl) keybd_event(0x11, 0, 2, UIntPtr.Zero);
        Thread.Sleep(25);
    }
    public static string EditText(IntPtr top) {
        IntPtr e = FindWindowExW(top, IntPtr.Zero, "Edit", null);
        if (e == IntPtr.Zero) return "<no Edit>";
        var s = new StringBuilder(8192); SendMessageW(e, 0x000D, (IntPtr)8192, s); return s.ToString();
    }
}
"@
[W]::SetProcessDPIAware() | Out-Null

$OcrPs = "$Out\tmp\ocr.ps1"
@'
param([string]$ImagePath)
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]
function Await($t, $rt) { $n = $asTaskGeneric.MakeGenericMethod($rt).Invoke($null, @($t)); $n.Wait(-1) | Out-Null; $n.Result }
[Windows.Storage.StorageFile, Windows.Storage, ContentType=WindowsRuntime] | Out-Null
[Windows.Graphics.Imaging.BitmapDecoder, Windows.Graphics.Imaging, ContentType=WindowsRuntime] | Out-Null
[Windows.Media.Ocr.OcrEngine, Windows.Foundation, ContentType=WindowsRuntime] | Out-Null
$engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
if (-not $engine) { $engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromLanguage([Windows.Globalization.Language, Windows.Globalization, ContentType=WindowsRuntime]::new("en-US")) }
$file = Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync($ImagePath)) ([Windows.Storage.StorageFile])
$stream = Await ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
$decoder = Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
$bitmap = Await ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
$result = Await ($engine.RecognizeAsync($bitmap)) ([Windows.Media.Ocr.OcrResult])
foreach ($line in $result.Lines) { foreach ($w in $line.Words) { $r = $w.BoundingRect; Write-Output ("{0} {1} {2} {3} {4}" -f [int]$r.X, [int]$r.Y, [int]$r.Width, [int]$r.Height, $w.Text) } }
$stream.Dispose()
'@ | Set-Content -Path $OcrPs -Encoding UTF8
function Ocr([string]$png) { return @(& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $OcrPs $png 2>$null) }
function Word($lines, [string]$re, [int]$nth = 1, [int]$minX = 0) {
    $c = 0
    foreach ($l in $lines) { $p = $l.Split(" ", 5); if ($p.Count -ge 5 -and $p[4] -match $re -and [int]$p[0] -ge $minX) { $c++; if ($c -eq $nth) { return @([int]$p[0], [int]$p[1], [int]$p[2], [int]$p[3], $p[4]) } } }
    return $null
}
function WordLow($lines, [string]$re) {
    $best = $null
    foreach ($l in $lines) { $p = $l.Split(" ", 5); if ($p.Count -ge 5 -and $p[4] -match $re) { if (-not $best -or [int]$p[1] -gt $best[1]) { $best = @([int]$p[0], [int]$p[1], [int]$p[2], [int]$p[3], $p[4]) } } }
    return $best
}
function SheetX($lines) { $w = Word $lines '^What$' 1 400; if ($w) { return $w[0] - 130 } else { return 560 } }
function Shot([int[]]$r, [string]$path) {
    $bmp = New-Object System.Drawing.Bitmap($r[2], $r[3]); $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($r[0], $r[1], 0, 0, $bmp.Size); $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png); $g.Dispose(); $bmp.Dispose()
}
function ClipSet([string]$s) { Set-Clipboard -Value $s }
function ClipGet() { $t = Get-Clipboard -Raw; if ($null -eq $t) { $t = "" }; return ($t | ConvertTo-Json -Compress) }

$Fx = "$Out\tmp\fx"; New-Item -ItemType Directory -Force $Fx | Out-Null
@(
    "Ana Ruiz: Let's start with the numbers from last week.",
    "Ben Okafor: We could ship the smaller version first and learn from it.",
    "Ana Ruiz: I'd like to see the designs before we commit to a date.",
    "Ben Okafor: Ana will share the final designs by Thursday.",
    "Chloe Martin: Chloe will follow up with legal about the contract.",
    "Ana Ruiz: Pricing should stay simple, with one plan for teams.",
    "Ben Okafor: Agreed, let's move on to the next item."
) | Set-Content "$Fx\transcript.txt" -Encoding UTF8
@("Title: Launch planning", "### Summary", "", "Ship the smaller version first.") | Set-Content "$Fx\notes.md" -Encoding UTF8
$Answer = "We agreed to **ship the smaller version first** and learn from it.`n`n- Ana will share the final designs by Thursday.`n- Chloe will follow up with legal about the contract.`n`nPricing should stay simple, with one plan for teams."
[System.IO.File]::WriteAllText("$Fx\answer.txt", $Answer)
$Question = "What did we decide about the launch?"

# Proof header
$hdr = @("host=$env:COMPUTERNAME runner=$env:RUNNER_NAME os=$((Get-CimInstance Win32_OperatingSystem).Caption) date=$((Get-Date).ToUniversalTime().ToString('s'))Z", "probe_branch_HEAD=$(git -C $Here rev-parse HEAD)")
foreach ($k in @("b54e7", "d7a04", "ae2d4", "ca6d8", "da2db")) {
    if (-not (Test-Path $Bin[$k])) { continue }
    $hdr += "--- $k"
    $hdr += (Get-Content "$Out\header-$k.txt")
    $hdr += "sha256_on_runner=$((Get-FileHash $Bin[$k] -Algorithm SHA256).Hash.ToLower())"
}
$hdr | Set-Content "$Out\header-win.txt" -Encoding UTF8
$hdr | ForEach-Object { Write-Host $_ }

function Write-Store([string]$prof, [string]$theme) {
    New-Item -ItemType Directory -Force -Path "$prof\data", "$prof\logs" | Out-Null
    $now = [int][double]::Parse((Get-Date -UFormat %s))
    $json = '{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0,"theme":"' + $theme + '","uiLanguage":"en","serverUrl":"http://127.0.0.1:9"},"auth":{"secret":{"api_key":"ci-test-key"},"user_id":"citestuser0001","plan":{"upgraded":true,"manual":false,"last_checked":' + $now + '},"organizations":[]}}'
    [System.IO.File]::WriteAllText("$prof\data\store", $json)
    if (-not ((Get-Content "$prof\data\store" -Raw) -match '"serverUrl":"http://127.0.0.1:9"')) { throw "store missing serverUrl" }
}
function Start-Cap([string]$k, [string]$prof, [hashtable]$extra) {
    $env:CAP_GPUI_APP_DATA_DIR = "$prof\data"; $env:CAP_GPUI_RECORDINGS_DIR = "$prof\data\rec"; $env:CAP_GPUI_LOG_DIR = "$prof\logs"
    $env:CAP_GPUI_TAURI_STORE = "$prof\data\store"; $env:CAP_GPUI_NO_TRAY = "1"; $env:CAP_GPUI_LOCALE = "en"; $env:CAP_GPUI_AUTO_NO_MIC = "1"
    $env:CAP_GPUI_TEST_SERVER_IS_CAP = "1"; $env:NO_PROXY = "127.0.0.1,localhost"
    Remove-Item Env:CAP_RENDER_FORCE_SOFTWARE_ADAPTER -ErrorAction SilentlyContinue
    foreach ($n in @("CAP_GPUI_DOCS_SEED", "CAP_GPUI_DOCS_CORPUS", "CAP_GPUI_DOCS_OPEN", "CAP_GPUI_DOCS_STATE", "CAP_GPUI_ASK_DEMO")) { Remove-Item "Env:$n" -ErrorAction SilentlyContinue }
    $env:RUST_LOG = "warn,cap_gpui=info"
    foreach ($e in $extra.Keys) { Set-Item -Path "Env:$e" -Value $extra[$e] }
    $tag = [Guid]::NewGuid().ToString("N").Substring(0, 6)
    return Start-Process -FilePath $Bin[$k] -RedirectStandardOutput "$prof\logs\out-$tag.log" -RedirectStandardError "$prof\logs\err-$tag.log" -PassThru
}
function Stop-Cap($p) { if ($p -and -not $p.HasExited) { try { $p.Kill() } catch {}; Start-Sleep -Milliseconds 800 } }
function Wait-Win([int]$procId, [string]$title, [int]$minW, [int]$maxW, [int]$ms) {
    $sw = [Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt $ms) { $l = [W]::Wins($procId, $title, $minW, $maxW); if ($l.Count -gt 0) { return $l[0] }; Start-Sleep -Milliseconds 40 }
    return [IntPtr]::Zero
}

################ D1 ################
$D1 = "$Out\d1-rows.csv"
"build,state,trial,result,ms,notes_windows,main_visible_before_click,detail" | Set-Content $D1
function Notes-Wins([int]$procId) { return [W]::Wins($procId, "Cap Notes", 300, 0) }
function Main-Win([int]$procId) { return [W]::Wins($procId, "*", 200, 520) | Where-Object { [W]::Title($_) -ne "Cap Notes" -and ([W]::Client($_))[3] -ge 300 } | Select-Object -First 1 }
function Wait-Focus([int]$procId, [int]$ms) {
    # ms until the foreground window is a visible, non-minimized Cap Notes window and stays so 300 ms.
    $sw = [Diagnostics.Stopwatch]::StartNew(); $first = -1; $last = ""
    while ($sw.ElapsedMilliseconds -lt $ms) {
        $fg = [W]::GetForegroundWindow(); [uint32]$fp = 0; [W]::GetWindowThreadProcessId($fg, [ref]$fp) | Out-Null
        $t = [W]::Title($fg); $ok = ($fp -eq $procId -and $t -eq "Cap Notes" -and -not [W]::IsIconic($fg) -and [W]::IsWindowVisible($fg))
        $last = "fg_pid=$(if ($fp -eq $procId) {'cap'} else {$fp}) fg_title=$t"
        if ($ok) { if ($first -lt 0) { $first = $sw.ElapsedMilliseconds }; if ($sw.ElapsedMilliseconds - $first -ge 300) { return @("FOCUSED", $first, $last) } } else { $first = -1 }
        Start-Sleep -Milliseconds 15
    }
    return @("NOT", $ms, $last)
}
function Reopen([string]$k, [string]$prof) {
    $q = Start-Cap $k $prof @{}; try { $q.WaitForExit(3000) | Out-Null } catch {}
    $sw = [Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt 6000) { $m = Main-Win $script:P.Id; if ($m) { break }; Start-Sleep -Milliseconds 50 }
    Start-Sleep -Milliseconds 600
    return $m
}
function Tile-Click() {
    $m = Main-Win $script:P.Id
    if (-not $m) { return $false }
    $c = [W]::Client($m); [W]::Click($c[0] + $script:TX, $c[1] + $script:TY, 1); return $true
}
function Notepad-Front() {
    $r = New-Object W+RECT; [W]::GetWindowRect($script:NP, [ref]$r) | Out-Null
    [W]::Click($r.Left + 200, $r.Top + 12, 1); Start-Sleep -Milliseconds 400
}
function Record([string]$k, [string]$state, [int]$i, [bool]$mainVis) {
    $res = Wait-Focus $script:P.Id 3000
    Start-Sleep -Milliseconds 400
    $cnt = (Notes-Wins $script:P.Id).Count
    "$k,$state,$i,$($res[0]),$($res[1]),$cnt,$mainVis,`"$($res[2])`"" | Add-Content $D1
    Log "D1 $k $state #$i $($res[0]) $($res[1])ms notes=$cnt main_visible=$mainVis"
}
function Ensure-Open([string]$k, [string]$prof) {
    $nw = Notes-Wins $script:P.Id
    if ($nw.Count -gt 0 -and [W]::IsIconic($nw[0])) { [W]::ShowWindow($nw[0], 9) | Out-Null; Start-Sleep -Milliseconds 500 }
    if ((Notes-Wins $script:P.Id).Count -eq 0) { Reopen $k $prof | Out-Null; Tile-Click | Out-Null; Wait-Focus $script:P.Id 4000 | Out-Null }
}

if ($Only -eq "" -or $Only -eq "d1") {
    $np = Start-Process notepad -PassThru; Start-Sleep -Seconds 2
    $script:NP = $np.MainWindowHandle
    [W]::SetWindowPos($script:NP, [IntPtr]::Zero, 60, 60, 700, 500, 0x0040) | Out-Null
    foreach ($k in @("b54e7", "d7a04")) {
        $prof = "$Out\tmp\d1-$k"; Write-Store $prof "light"
        $script:P = Start-Cap $k $prof @{}
        $m = $null; $sw = [Diagnostics.Stopwatch]::StartNew()
        while ($sw.ElapsedMilliseconds -lt 20000 -and -not $m) { $m = Main-Win $script:P.Id; Start-Sleep -Milliseconds 100 }
        if (-not $m) { Log "D1 $k main window never showed; windows: $(([W]::Wins($script:P.Id, "*", 0, 0) | ForEach-Object { "$([W]::Title($_))=$(([W]::Client($_)) -join 'x')" }) -join '; ')"; continue }
        Start-Sleep -Milliseconds 1500
        $c = [W]::Client($m); Shot $c "$Out\stills\d1-main-$k.png"
        $w = Word (Ocr "$Out\stills\d1-main-$k.png") '^Notes$'
        if ($w) { $script:TX = $w[0] + [int]($w[2] / 2); $script:TY = $w[1] - 10; $src = "ocr" }
        else { $script:TX = [int]($c[2] * 0.813); $script:TY = [int]($c[3] * 0.48); $src = "layout" }
        Log "D1 $k tile from $src"
        Log "D1 $k pid=$($script:P.Id) main=$($c -join ',') tile=($($script:TX),$($script:TY))"
        Tile-Click | Out-Null; Wait-Focus $script:P.Id 5000 | Out-Null
        for ($i = 1; $i -le $N; $i++) {
            Ensure-Open $k $prof
            $nw = Notes-Wins $script:P.Id; foreach ($h in $nw) { [W]::PostMessageW($h, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null }
            Start-Sleep -Milliseconds 1200
            Reopen $k $prof | Out-Null
            $mv = [bool](Main-Win $script:P.Id); Tile-Click | Out-Null; Record $k "1-closed" $i $mv
        }
        for ($i = 1; $i -le $N; $i++) {
            Ensure-Open $k $prof
            Notepad-Front
            Reopen $k $prof | Out-Null
            $mv = [bool](Main-Win $script:P.Id); Tile-Click | Out-Null; Record $k "2-behind-notepad" $i $mv
        }
        for ($i = 1; $i -le $N; $i++) {
            Ensure-Open $k $prof
            $nw = Notes-Wins $script:P.Id; if ($nw.Count -gt 0) { [W]::ShowWindow($nw[0], 6) | Out-Null }
            Start-Sleep -Milliseconds 800
            Reopen $k $prof | Out-Null
            $mv = [bool](Main-Win $script:P.Id); Tile-Click | Out-Null; Record $k "3-minimized" $i $mv
        }
        for ($i = 1; $i -le $N; $i++) {
            Ensure-Open $k $prof
            Reopen $k $prof | Out-Null
            $nw = Notes-Wins $script:P.Id; foreach ($h in $nw) { [W]::PostMessageW($h, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null }
            Start-Sleep -Milliseconds 30
            $mv = [bool](Main-Win $script:P.Id); Tile-Click | Out-Null; Record $k "4-rapid-close-reopen" $i $mv
        }
        Stop-Cap $script:P
        Get-Process -Name "cap-gpui" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    }
    Stop-Process -Id $np.Id -Force -ErrorAction SilentlyContinue
}

################ A1 ################
$A1 = "$Out\a1-table-win.md"
"| build | row | result |`n|---|---|---|" | Set-Content $A1
function Row1([string]$b, [string]$r, [string]$v) { "| $b | $r | $v |" | Add-Content $A1; Log "A1 $b $r => $v" }
function Docs-Launch([string]$k, [string]$prof, [string]$theme, [hashtable]$extra) {
    Write-Store $prof $theme
    $e = @{ CAP_GPUI_DOCS_SEED = "0"; CAP_GPUI_DOCS_CORPUS = "$Fx\transcript.txt|$Fx\notes.md"; CAP_GPUI_DOCS_OPEN = "1" }
    foreach ($x in $extra.Keys) { $e[$x] = $extra[$x] }
    $script:P = Start-Cap $k $prof $e
    $h = Wait-Win $script:P.Id "Cap Notes" 300 0 30000
    if ($h -eq [IntPtr]::Zero) { Log "no Notes window for $k"; return $null }
    Start-Sleep -Milliseconds 1500
    $mw = Main-Win $script:P.Id
    if ($mw) { [W]::ShowWindow($mw, 0) | Out-Null; Log "main window hidden for Notes rows" } else { Log "no main window to hide" }
    [W]::SetWindowPos($h, [IntPtr]::Zero, 0, 0, 1000, 690, 0x0040) | Out-Null
    Start-Sleep -Milliseconds 1500
    [W]::Click([W]::Client($h)[0] + 450, [W]::Client($h)[1] + 12, 1)
    Start-Sleep -Milliseconds 800
    [W]::Move(1500, 1000)
    Start-Sleep -Milliseconds 800
    return $h
}
if ($Only -eq "" -or $Only -eq "a1") {
    foreach ($k in @("b54e7", "ae2d4")) {
        $label = if ($k -eq "b54e7") { "base 54e7511f57" } else { "head e2d44231af" }
        $h = Docs-Launch $k "$Out\tmp\a1-$k" "light" @{ CAP_GPUI_DOCS_STATE = "select:0,sheet"; CAP_GPUI_ASK_DEMO = "$Question|$Answer" }
        if (-not $h) { Row1 $label "launch" "Notes window did not open"; continue }
        $c = [W]::Client($h); Shot $c "$Out\stills\a1-sheet-$k.png"
        $o = Ocr "$Out\stills\a1-sheet-$k.png"; $o | Set-Content "$Out\logs\a1-ocr-$k.txt"
        $sx = SheetX $o; Log "A1 $k sheet starts at x=$sx"
        $ag = Word $o '^agreed$' 1 $sx; $th = Word $o '^Thursday' 1 $sx; $sm = Word $o '^smaller$' 1 $sx; $ch = Word $o '^Chloe$' 1 $sx
        $we = $null; foreach ($l in $o) { $p = $l.Split(" ", 5); if ($ag -and $p[4] -eq "We" -and [int]$p[0] -ge $sx -and [Math]::Abs([int]$p[1] - $ag[1]) -lt 8) { $we = @([int]$p[0], [int]$p[1], [int]$p[2], [int]$p[3]) } }
        if (-not ($ag -and $th -and $sm -and $ch -and $we)) { Row1 $label "locate answer words" "OCR miss: agreed=$([bool]$ag) We=$([bool]$we) Thursday=$([bool]$th) smaller=$([bool]$sm) Chloe=$([bool]$ch)" }
        else {
            ClipSet "SENTINEL-drag"
            [W]::Drag($c[0] + $we[0] - 3, $c[1] + $we[1] + [int]($we[3] / 2), $c[0] + $th[0] + $th[2] + 2, $c[1] + $th[1] + [int]($th[3] / 2))
            Start-Sleep -Milliseconds 300; Shot $c "$Out\stills\a1-drag-$k.png"
            [W]::Key(0x43, $true); Start-Sleep -Milliseconds 400
            Row1 $label "drag We..Thursday. + Ctrl+C (clipboard)" (ClipGet)
            $np = Start-Process notepad -PassThru; Start-Sleep -Seconds 2
            [W]::Key(0x56, $true); Start-Sleep -Milliseconds 500
            $txt = [W]::EditText($np.MainWindowHandle)
            Row1 $label "paste into Notepad (Edit text)" ($txt | ConvertTo-Json -Compress)
            Stop-Process -Id $np.Id -Force -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 600
            [W]::Click($c[0] + 600, $c[1] + 10, 1); Start-Sleep -Milliseconds 400
            ClipSet "SENTINEL-dbl"
            [W]::Click($c[0] + $sm[0] + [int]($sm[2] / 2), $c[1] + $sm[1] + [int]($sm[3] / 2), 2); Start-Sleep -Milliseconds 300
            Shot $c "$Out\stills\a1-dbl-$k.png"; [W]::Key(0x43, $true); Start-Sleep -Milliseconds 400
            Row1 $label "double-click 'smaller' + Ctrl+C" (ClipGet)
            ClipSet "SENTINEL-tri"
            [W]::Click($c[0] + $ch[0] + [int]($ch[2] / 2), $c[1] + $ch[1] + [int]($ch[3] / 2), 3); Start-Sleep -Milliseconds 300
            Shot $c "$Out\stills\a1-triple-$k.png"; [W]::Key(0x43, $true); Start-Sleep -Milliseconds 400
            Row1 $label "triple-click 'Chloe' line + Ctrl+C" (ClipGet)
        }
        ClipSet "SENTINEL-copybtn"; [W]::Move(1500, 1000); Start-Sleep -Milliseconds 400
        Shot $c "$Out\tmp\pre-copy-$k.png"; $o2 = Ocr "$Out\tmp\pre-copy-$k.png"
        $cb = Word $o2 '^Copy$'
        if ($cb) { [W]::Click($c[0] + $cb[0] + [int]($cb[2] / 2), $c[1] + $cb[1] + [int]($cb[3] / 2), 1); Start-Sleep -Milliseconds 300; Shot $c "$Out\stills\a1-copied-$k.png"; Row1 $label "Copy button (clipboard)" (ClipGet) }
        else { Row1 $label "Copy button" "no Copy button on screen (OCR)" }
        [W]::Move(1500, 1000); Start-Sleep -Milliseconds 300
        Shot $c "$Out\tmp\pre-ts-$k.png"; $o3 = Ocr "$Out\tmp\pre-ts-$k.png"; $o3 | Set-Content "$Out\logs\a1-ocr3-$k.txt"
        $ts = Word $o3 '^\d{1,2}:\d\d$' 1 (SheetX $o3)
        if ($ts) {
            [W]::Click($c[0] + $ts[0] + [int]($ts[2] / 2), $c[1] + $ts[1] + [int]($ts[3] / 2), 1); Start-Sleep -Milliseconds 1200
            [W]::Move(1500, 1000); Start-Sleep -Milliseconds 300
            Shot $c "$Out\stills\a1-ts-after-$k.png"
            $dres = & $Py "$Here\img.py" diff "$Out\tmp\pre-ts-$k.png" "$Out\stills\a1-ts-after-$k.png" "$Out\tmp\ts-diff-$k.png"
            $o4 = Ocr "$Out\stills\a1-ts-after-$k.png"; $newtx = @($o4 | Where-Object { $_ -match ' (numbers|designs|item\.?)$' }).Count
            Row1 $label "plain click on time $($ts[4])" "view changed: $dres; transcript words now on screen: $newtx"
        } else { Row1 $label "plain click on time" "no time chip found (OCR)" }
        Stop-Cap $script:P
        $h = Docs-Launch $k "$Out\tmp\a1esc-$k" "light" @{ CAP_GPUI_DOCS_STATE = "select:0,sheet"; CAP_GPUI_ASK_DEMO = "$Question|$Answer" }
        if ($h) {
            $c = [W]::Client($h); Shot $c "$Out\tmp\esc-pre-$k.png"; $o5 = Ocr "$Out\tmp\esc-pre-$k.png"
            $pr = Word $o5 '^Pricing$' 1 (SheetX $o5)
            if ($pr) { [W]::Click($c[0] + $pr[0] + [int]($pr[2] / 2), $c[1] + $pr[1] + [int]($pr[3] / 2), 1) } else { [W]::Click($c[0] + 600, $c[1] + 10, 1) }
            Start-Sleep -Milliseconds 400; [W]::Key(0x1B, $false); Start-Sleep -Milliseconds 1200; [W]::Move(1500, 1000); Start-Sleep -Milliseconds 300
            Shot $c "$Out\stills\a1-esc-after-$k.png"; $o6 = Ocr "$Out\stills\a1-esc-after-$k.png"
            $before = @($o5 | Where-Object { $_ -match ' (decide|Copy)$' }).Count
            $still = @($o6 | Where-Object { $_ -match ' (decide|Copy)$' }).Count
            Row1 $label "click answer, Escape" "Ask sheet words (question 'decide', 'Copy') before=$before after=$still (after 0 = Ask closed)"
            Stop-Cap $script:P
        }
    }
    $o = Ocr "$Out\stills\a1-sheet-ae2d4.png"; $cb = Word $o '^Copy$'
    $mask = @(); if ($cb) { $mask = @("$($cb[0] - 30),$($cb[1] - 12),$($cb[2] + 60),$($cb[3] + 24)") }
    $d = & $Py "$Here\img.py" diff "$Out\stills\a1-sheet-b54e7.png" "$Out\stills\a1-sheet-ae2d4.png" "$Out\stills\a1-sheet-diff-win.png" @mask
    Row1 "base vs head" "Ask sheet still, Copy button masked ($($mask -join ' '))" "$d"
}

################ A2 ################
$A2 = "$Out\a2-table-win.md"
"| build | theme | motion | distinct frames (16 caps / 2 s) | CPU % thinking (2 s) | after answer |`n|---|---|---|---|---|---|" | Set-Content $A2
if ($Only -eq "" -or $Only -eq "a2") {
    $mock = Start-Process $Py -ArgumentList @("$Here\mock_server.py", "9", "12000", "$Fx\answer.txt") -RedirectStandardOutput "$Out\logs\mock.log" -RedirectStandardError "$Out\logs\mock.err" -PassThru
    Start-Sleep -Seconds 2
    try { Log "mock: $((Invoke-WebRequest -UseBasicParsing http://127.0.0.1:9/api/desktop/meetings/capabilities -TimeoutSec 3).Content)" } catch { Log "mock check failed: $_" }
    function A2Run([string]$k, [string]$theme, [string]$motion, [string]$label) {
        $tag = "$k-$theme-$motion"
        $h = Docs-Launch $k "$Out\tmp\a2-$tag" $theme @{ CAP_GPUI_DOCS_STATE = "select:0" }
        if (-not $h) { "| $label | $theme | $motion | Notes did not open | - | - |" | Add-Content $A2; return }
        $c = [W]::Client($h); Shot $c "$Out\tmp\a2-pre-$tag.png"; $o = Ocr "$Out\tmp\a2-pre-$tag.png"
        $q = WordLow $o '^meeting$'
        if (-not $q) { "| $label | $theme | $motion | Ask input not found (OCR) | - | - |" | Add-Content $A2; Stop-Cap $script:P; return }
        [W]::Click($c[0] + $q[0] + [int]($q[2] / 2), $c[1] + $q[1] + [int]($q[3] / 2), 1); Start-Sleep -Milliseconds 400
        [System.Windows.Forms.SendKeys]::SendWait("What did we decide?"); Start-Sleep -Milliseconds 200
        [W]::Key(0x0D, $false); [W]::Move(1500, 1000)
        Start-Sleep -Milliseconds 400; Shot $c "$Out\stills\a2-$tag-t0.4.png"
        Start-Sleep -Milliseconds 1200; Shot $c "$Out\stills\a2-$tag-t1.6.png"
        $p = Get-Process -Id $script:P.Id; $c0 = $p.TotalProcessorTime.TotalMilliseconds; $sw = [Diagnostics.Stopwatch]::StartNew()
        Start-Sleep -Milliseconds 2000
        $p.Refresh(); $cpu = [Math]::Round(($p.TotalProcessorTime.TotalMilliseconds - $c0) / $sw.ElapsedMilliseconds * 100, 1)
        $ot = Ocr "$Out\stills\a2-$tag-t1.6.png"; $tk = Word $ot '^Thinking'
        $rect = "0,0,10,10"; if ($tk) { $rect = "$([Math]::Max(0, $tk[0] - 90)),$($tk[1] - 24),$($tk[2] + 260),$($tk[3] + 48)" }
        $frames = @()
        for ($i = 0; $i -lt 16; $i++) { Shot $c "$Out\tmp\f-$tag-$i.png"; & $Py "$Here\img.py" crop "$Out\tmp\f-$tag-$i.png" "$Out\tmp\fc-$tag-$i.png" $rect; $frames += "$Out\tmp\fc-$tag-$i.png"; Start-Sleep -Milliseconds 125 }
        $dist = (& $Py "$Here\img.py" distinct @frames) + " crop=$rect"
        Copy-Item "$Out\tmp\fc-$tag-3.png" "$Out\stills\a2-$tag-crop3.png" -ErrorAction SilentlyContinue
        Copy-Item "$Out\tmp\fc-$tag-9.png" "$Out\stills\a2-$tag-crop9.png" -ErrorAction SilentlyContinue
        Shot $c "$Out\stills\a2-$tag-t8.png"
        Start-Sleep -Seconds 7
        Shot $c "$Out\stills\a2-$tag-answer.png"; $oa = Ocr "$Out\stills\a2-$tag-answer.png"
        $th = Word $oa '^Thought$'; $thought = "no Thought line"
        if ($th) { $thought = (@($oa | Where-Object { $p2 = $_.Split(" ", 5); [Math]::Abs([int]$p2[1] - $th[1]) -lt 6 } | ForEach-Object { $_.Split(" ", 5)[4] }) -join " ") }
        $tw = @($oa | Where-Object { $_ -match ' Thinking' }).Count
        "| $label | $theme | $motion | $dist | $cpu | $thought; Thinking still shown: $tw |" | Add-Content $A2
        Log "A2 $label $theme $motion [$dist] cpu=$cpu [$thought]"
        Stop-Cap $script:P
        Get-ChildItem "$Out\tmp" -Filter "f-$tag-*.png" | Remove-Item -Force -ErrorAction SilentlyContinue
    }
    $labels = @{ ae2d4 = "base e2d44231af"; ca6d8 = "old head a6d86c72a6"; da2db = "head dbba1208db" }
    foreach ($k in @("ae2d4", "ca6d8", "da2db")) {
        if (-not (Test-Path $Bin[$k])) { continue }
        A2Run $k "light" "motion" $labels[$k]
        A2Run $k "dark" "motion" $labels[$k]
    }
    # Windows "Show animations" off (SPI_SETCLIENTAREAANIMATION = 0x1043).
    [W]::SystemParametersInfoW(0x1043, 0, [IntPtr]::Zero, 3) | Out-Null
    Log "Windows client area animation set off"
    if (Test-Path $Bin["da2db"]) { A2Run "da2db" "light" "os-animations-off" "head dbba1208db" } else { A2Run "ca6d8" "light" "os-animations-off" "old head a6d86c72a6" }
    [W]::SystemParametersInfoW(0x1043, 0, [IntPtr]1, 3) | Out-Null
    Stop-Process -Id $mock.Id -Force -ErrorAction SilentlyContinue
}
Get-Content $A1 -ErrorAction SilentlyContinue | Write-Host
Get-Content $A2 -ErrorAction SilentlyContinue | Write-Host
