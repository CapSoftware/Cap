# url-windows.ps1 -Bin <cap-gpui.exe> -Out <dir>: every cap-desktop://screenshot/<name> URL on Windows
# (hosted windows-2022, 1920x1080). The build is copied to an install-like Cap.exe, which claims the
# cap-desktop scheme in HKCU on launch the way an installed Cap does; each URL is then opened through
# the shell (Start-Process <url>), so Windows starts Cap.exe "<url>" and that forwards it to the
# running instance. One fresh launch per step on one shared profile. Real input via SetCursorPos +
# mouse_event, as in windows.ps1.
param([string]$Bin, [string]$Out)
$ErrorActionPreference = "Continue"
New-Item -ItemType Directory -Force -Path $Out | Out-Null
$Out = (Resolve-Path $Out).Path
$Here = Split-Path -Parent $MyInvocation.MyCommand.Path
$P = Join-Path $Out "profile"
Remove-Item -Recurse -Force $P -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path "$P\appdata", "$P\recordings", "$P\export" | Out-Null
$Res = Join-Path $Out "e2e.tsv"
"step`tverdict`tchecks`terrors" | Set-Content $Res

# Install-like copy: Cap.exe outside any target folder, with the DLLs beside it.
$Inst = Join-Path $env:RUNNER_TEMP "CapUrlTest"
New-Item -ItemType Directory -Force -Path $Inst | Out-Null
Copy-Item $Bin (Join-Path $Inst "Cap.exe") -Force
foreach ($d in @((Split-Path -Parent $Bin), "$env:GITHUB_WORKSPACE\target\debug")) {
  if (Test-Path $d) { Get-ChildItem $d -Filter *.dll | Copy-Item -Destination $Inst -Force }
}
$Exe = Join-Path $Inst "Cap.exe"
Remove-Item -Recurse -Force "HKCU:\Software\Classes\cap-desktop" -ErrorAction SilentlyContinue

Add-Type -AssemblyName System.Drawing, System.Windows.Forms
Add-Type @"
using System; using System.Runtime.InteropServices;
public static class In {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, uint d, UIntPtr e);
  [DllImport("user32.dll")] public static extern void keybd_event(byte k, byte s, uint f, UIntPtr e);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
}
public static class Wn { [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int hh, bool r);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h); }
"@
[In]::SetProcessDPIAware() | Out-Null
$B = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$SW = $B.Width; $SH = $B.Height
"display ${SW}x${SH}" | Tee-Object -FilePath (Join-Path $Out "run.log")

function Shot($name) {
  $bmp = New-Object System.Drawing.Bitmap $SW, $SH
  $g = [System.Drawing.Graphics]::FromImage($bmp); $g.CopyFromScreen(0, 0, 0, 0, $bmp.Size)
  $bmp.Save((Join-Path $Out "$name.png"), [System.Drawing.Imaging.ImageFormat]::Png); $g.Dispose(); $bmp.Dispose()
}
function Drag($x0, $y0, $x1, $y1) {
  [In]::SetCursorPos($x0, $y0); Start-Sleep -Milliseconds 80
  [In]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero)
  for ($s = 1; $s -le 8; $s++) { [In]::SetCursorPos($x0 + ($x1 - $x0) * $s / 8, $y0 + ($y1 - $y0) * $s / 8); Start-Sleep -Milliseconds 20 }
  Start-Sleep -Milliseconds 100; [In]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)
}
function Click($x, $y) { [In]::SetCursorPos($x, $y); Start-Sleep -Milliseconds 80; [In]::mouse_event(0x0002,0,0,0,[UIntPtr]::Zero); Start-Sleep -Milliseconds 60; [In]::mouse_event(0x0004,0,0,0,[UIntPtr]::Zero) }
function Key($vk) { [In]::keybd_event($vk, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 40; [In]::keybd_event($vk, 0, 2, [UIntPtr]::Zero) }
function Store([string[]]$extra) { & python "$Here\steps.py" store "$P\store" ("screenshot_output.exportPath=" + (ConvertTo-Json "$P\export")) @extra }

# The profile stays in this process's environment, so the Cap.exe the shell starts for a URL
# (it inherits it) finds the running instance.
$env:CAP_GPUI_APP_DATA_DIR = "$P\appdata"; $env:CAP_GPUI_TAURI_STORE = "$P\store"; $env:CAP_GPUI_RECORDINGS_DIR = "$P\recordings"
$env:RUST_LOG = "info"; $env:NO_COLOR = "1"
$script:App = $null; $script:Log = $null; $script:Step = $null
function Launch($step) {
  $script:Step = $step; $script:Log = Join-Path $Out "$step.log"; Set-Content -Path "$P\.launched" -Value (Get-Date -Format o)
  $script:App = Start-Process -FilePath $Exe -PassThru -RedirectStandardOutput $script:Log -RedirectStandardError "$($script:Log).err"
  Start-Sleep 9
}
function Url($u) {
  "$(Get-Date -Format HH:mm:ss) $($script:Step) open $u" | Add-Content (Join-Path $Out "run.log")
  Start-Process $u
}
function Stop-App {
  if ($script:App) { Stop-Process -Id $script:App.Id -Force -ErrorAction SilentlyContinue }
  Get-Process Cap -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $Exe } | Stop-Process -Force -ErrorAction SilentlyContinue
  Start-Sleep -Seconds 1
}
function Logs { Get-Content $script:Log, "$($script:Log).err" -ErrorAction SilentlyContinue | Out-String }
function WaitLog($text, $secs = 10) { for ($i = 0; $i -lt $secs * 10; $i++) { if ((Logs).Contains($text)) { return $true }; Start-Sleep -Milliseconds 100 }; return $false }
function Check([string[]]$exp) {
  $all = "$($script:Log).all"; Logs | Set-Content $all
  $row = & python "$Here\steps.py" check $script:Step $P $all @exp; $row | Add-Content $Res; $row }

$txt = Join-Path $Out "text-target.txt"
"The quick brown fox jumps over the lazy dog 0123456789`r`nCapture text harness line two: Screenshots stay fast" | Set-Content $txt
$note = Start-Process notepad -ArgumentList $txt -PassThru; Start-Sleep 2

# The first launch claims the scheme for this Cap.exe.
Store @(); Launch "fullscreen"
$cmd = (Get-ItemProperty "HKCU:\Software\Classes\cap-desktop\shell\open\command" -ErrorAction SilentlyContinue).'(default)'
"handler: $cmd" | Tee-Object -FilePath (Join-Path $Out "run.log") -Append
"handler`t$(if ($cmd -like "*CapUrlTest\Cap.exe*") { 'PASS' } else { 'FAIL' })`tcommand=$cmd`t" | Add-Content $Res
Url "cap-desktop://screenshot/fullscreen"; WaitLog "screenshot captured" 25 | Out-Null; Start-Sleep 2; Shot "fullscreen"
Check @("bundle", "file:png", "size:${SW}x${SH}", "log:screenshot entry action=Fullscreen", "log:screenshot captured"); Stop-App

Store @(); Launch "area"; Url "cap-desktop://screenshot/area"; Start-Sleep 3; Shot "area-picker"; Drag 600 300 1000 600
WaitLog "screenshot captured" 10 | Out-Null; Start-Sleep 2; Check @("file:png", "size:400x300~6", "log:screenshot entry action=Area", "log:screenshot captured"); Stop-App

Store @(); Launch "previous"; Url "cap-desktop://screenshot/previous"; WaitLog "screenshot captured" 12 | Out-Null; Start-Sleep 1
Check @("file:png", "size:400x300~6", "log:screenshot entry action=PreviousArea", "log:screenshot captured"); Stop-App

Store @(); Launch "window"; Url "cap-desktop://screenshot/window"; Start-Sleep 3
[In]::SetCursorPos(400, 300); Start-Sleep -Milliseconds 600; Shot "window-picker"; Click 400 300
WaitLog "screenshot captured" 10 | Out-Null; Start-Sleep 2; Check @("file:png", "log:screenshot entry action=Window", "log:screenshot captured"); Stop-App

Store @("screenshotCapture.selfTimerSeconds=3"); Launch "timer"; Url "cap-desktop://screenshot/timer"; Start-Sleep 3; Drag 600 300 900 500
Start-Sleep 1; Shot "timer-countdown"; WaitLog "screenshot captured" 8 | Out-Null; Start-Sleep 2
Check @("file:png", "log:screenshot entry action=SelfTimer", "log:self-timer fired", "log:screenshot captured"); Stop-App

Store @(); Launch "all-in-one"; Url "cap-desktop://screenshot/all-in-one"; Start-Sleep 3; Shot "all-in-one-hud"; Drag 600 300 1000 600; Start-Sleep -Milliseconds 500; Key 0x41
WaitLog "screenshot captured" 8 | Out-Null; Start-Sleep 2; Check @("file:png", "log:screenshot entry action=AllInOne", "log:All-In-One opened", "log:screenshot captured"); Stop-App

Set-Clipboard -Value "none"
Store @(); Launch "text"
$nh = (Get-Process -Id $note.Id).MainWindowHandle; [Wn]::MoveWindow($nh, 0, 0, 1100, 420, $true) | Out-Null
(New-Object -ComObject WScript.Shell).AppActivate($note.Id) | Out-Null; [Wn]::SetForegroundWindow($nh) | Out-Null; Start-Sleep 1
Url "cap-desktop://screenshot/text"; Start-Sleep 3; Drag 10 60 1000 140; Start-Sleep 5; Shot "text"
Check @("log:screenshot entry action=Text", "log:capture text")
"text-clipboard`t$(if ((Get-Clipboard) -match 'quick brown|harness line two') { 'PASS' } else { 'FAIL' })`tclipboard=$((Get-Clipboard) -join ' ')`t" | Add-Content $Res; Stop-App

Store @(); Launch "scrolling"; Url "cap-desktop://screenshot/scrolling"; Start-Sleep 4; Shot "scrolling"
Check @("log:screenshot entry action=Scrolling", "log:scrolling capture: choose the area"); Stop-App

Store @(); Launch "pin-last"; Url "cap-desktop://screenshot/pin-last"; WaitLog "screenshot pinned" 8 | Out-Null; Start-Sleep 1; Shot "pin-last"
Check @("log:queueing screenshot URL action", "log:screenshot pinned"); Stop-App

Store @(); Launch "history"; Url "cap-desktop://screenshot/history"; Start-Sleep 4; Shot "history"
Check @("log:screenshot entry action=CaptureHistory", "log:capture history opened"); Stop-App

# Cold launch: Cap is not running; the shell starts Cap.exe "<url>". Its console output is not ours, so
# read the new part of Cap's own log file. The entry must run after capture startup, never before.
$LogDir = Join-Path $env:LOCALAPPDATA "so.cap.desktop\logs"
function Cold($step, $name, $expect) {
  $script:Step = $step; $script:App = $null; Set-Content -Path "$P\.launched" -Value (Get-Date -Format o)
  $before = @{}; Get-ChildItem $LogDir -File -ErrorAction SilentlyContinue | ForEach-Object { $before[$_.FullName] = $_.Length }
  Url "cap-desktop://screenshot/$name"
  $script:Log = Join-Path $Out "$step.log"
  for ($i = 0; $i -lt 200; $i++) {
    $text = ""; Get-ChildItem $LogDir -File -ErrorAction SilentlyContinue | ForEach-Object {
      $start = [int64]($before[$_.FullName]); $fs = [System.IO.File]::Open($_.FullName, 'Open', 'Read', 'ReadWrite')
      $fs.Seek($start, 'Begin') | Out-Null; $text += (New-Object System.IO.StreamReader($fs)).ReadToEnd(); $fs.Close() }
    Set-Content -Path $script:Log -Value $text
    if ($text.Contains($expect)) { break }; Start-Sleep -Milliseconds 100 }
  Start-Sleep 2; Shot $step
  $lines = Get-Content $script:Log
  $ready = ($lines | Select-String -SimpleMatch "capture startup done" | Select-Object -First 1).LineNumber
  $entry = ($lines | Select-String -SimpleMatch "screenshot entry" | Select-Object -First 1).LineNumber
  "$step-order`t$(if ($ready -and $entry -and $entry -gt $ready) { 'PASS' } else { 'FAIL' })`tstartup line $ready, entry line $entry`t" | Add-Content $Res
}
Store @(); Cold "cold-history" "history" "capture history opened"
Check @("log:screenshot entry action=CaptureHistory", "log:capture history opened"); Stop-App
# All-In-One keeps the area from the step above; a new drag starts outside it (its corner is a resize handle).
Store @(); Cold "cold-all-in-one" "all-in-one" "All-In-One opened"; Drag 1100 300 1500 600; Start-Sleep -Milliseconds 500; Key 0x41; Start-Sleep 4
Check @("file:png", "log:screenshot entry action=AllInOne", "log:All-In-One opened"); Stop-App
Store @(); Cold "cold-fullscreen" "fullscreen" "screenshot captured"
Check @("file:png", "log:screenshot entry action=Fullscreen", "log:screenshot captured"); Stop-App

# Gate, unchanged: a new install not yet asked sees the prompt and nothing runs before an answer.
Store @("general_settings.didAskAboutUrlSchemeApi=false", "general_settings.urlSchemeApiSeeded=true", "general_settings.allowUrlSchemeApi=true")
Launch "gate-ask"; Url "cap-desktop://screenshot/fullscreen"; Start-Sleep 4; Shot "gate-ask"
Check @("nolog:screenshot entry", "nolog:screenshot captured"); Stop-App
Store @("general_settings.didAskAboutUrlSchemeApi=true", "general_settings.allowUrlSchemeApi=false")
Launch "gate-off"; Url "cap-desktop://screenshot/fullscreen"; Start-Sleep 4
Check @("log:URL scheme API is off", "nolog:screenshot entry", "nolog:screenshot captured"); Stop-App

Stop-Process -Id $note.Id -Force -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force "HKCU:\Software\Classes\cap-desktop" -ErrorAction SilentlyContinue
Get-Content $Res
