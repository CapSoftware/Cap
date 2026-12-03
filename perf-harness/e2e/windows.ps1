# windows.ps1 -Bin <cap-gpui.exe> -Out <dir>: end-to-end screenshot run on a Windows desktop session
# (hosted windows-2022 or an EC2/Azure console box). Same steps as linux.sh. Entry points use
# CAP_GPUI_AUTO_HOTKEY; drags/clicks are real input via SetCursorPos + mouse_event; Ctrl+S via
# keybd_event. The app is started through Start-Process (a Git Bash launch never reaches the
# interactive desktop on the hosted runner).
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

Add-Type -AssemblyName System.Drawing, System.Windows.Forms
Add-Type @"
using System; using System.Runtime.InteropServices;
public static class In {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, uint d, UIntPtr e);
  [DllImport("user32.dll")] public static extern void keybd_event(byte k, byte s, uint f, UIntPtr e);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
}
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
function Key($vk, [byte[]]$mods = @()) {
  foreach ($m in $mods) { [In]::keybd_event($m, 0, 0, [UIntPtr]::Zero) }
  [In]::keybd_event($vk, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 40; [In]::keybd_event($vk, 0, 2, [UIntPtr]::Zero)
  foreach ($m in $mods) { [In]::keybd_event($m, 0, 2, [UIntPtr]::Zero) }
}
function Store([string[]]$extra) { & python "$Here\steps.py" store "$P\store" ("screenshot_output.exportPath=" + (ConvertTo-Json "$P\export")) @extra }
$script:App = $null; $script:Log = $null; $script:Step = $null
function Launch($step, [hashtable]$envs = @{}) {
  $script:Step = $step; $script:Log = Join-Path $Out "$step.log"; Set-Content -Path "$P\.launched" -Value (Get-Date -Format o)
  $env:CAP_GPUI_APP_DATA_DIR = "$P\appdata"; $env:CAP_GPUI_TAURI_STORE = "$P\store"; $env:CAP_GPUI_RECORDINGS_DIR = "$P\recordings"
  $env:RUST_LOG = "info"; $env:NO_COLOR = "1"
  foreach ($k in $envs.Keys) { Set-Item -Path "env:$k" -Value $envs[$k] }
  $script:App = Start-Process -FilePath $Bin -PassThru -RedirectStandardOutput $script:Log -RedirectStandardError "$($script:Log).err"
  foreach ($k in $envs.Keys) { Remove-Item -Path "env:$k" -ErrorAction SilentlyContinue }
}
function Stop-App { if ($script:App) { Stop-Process -Id $script:App.Id -Force -ErrorAction SilentlyContinue; Start-Sleep -Seconds 1 } }
function WaitLog($text, $secs = 10) { for ($i = 0; $i -lt $secs * 10; $i++) { if ((Test-Path $script:Log) -and (Select-String -Path $script:Log, "$($script:Log).err" -SimpleMatch $text -Quiet -ErrorAction SilentlyContinue)) { return $true }; Start-Sleep -Milliseconds 100 }; return $false }
function Check([string[]]$exp) {
  # The app may log to stdout or stderr depending on the build; check both.
  $all = "$($script:Log).all"; Get-Content $script:Log, "$($script:Log).err" -ErrorAction SilentlyContinue | Set-Content $all
  $row = & python "$Here\steps.py" check $script:Step $P $all @exp; $row | Add-Content $Res; $row }

$txt = Join-Path $Out "text-target.txt"
"The quick brown fox jumps over the lazy dog 0123456789`r`nCapture text harness line two: Screenshots stay fast" | Set-Content $txt
$note = Start-Process notepad -ArgumentList $txt -PassThru; Start-Sleep 2

Store @(); Launch "full" @{ CAP_GPUI_AUTO_HOTKEY = "screenshotDisplay" }; WaitLog "screenshot captured" 25 | Out-Null; Start-Sleep 2; Shot "full-card"
Check @("bundle", "file:png", "size:${SW}x${SH}", "log:screenshot captured", "log:screenshot saved"); Stop-App

Store @(); Launch "area" @{ CAP_GPUI_AUTO_HOTKEY = "screenshotArea" }; Start-Sleep 4; Shot "area-picker"; Drag 600 300 1000 600
WaitLog "screenshot captured" 10 | Out-Null; Start-Sleep 2; Shot "area-card"; Check @("file:png", "size:400x300~6", "log:screenshot captured"); Stop-App

Store @(); Launch "prev" @{ CAP_GPUI_AUTO_HOTKEY = "screenshotPreviousArea" }; WaitLog "screenshot captured" 12 | Out-Null; Start-Sleep 1
Check @("file:png", "size:400x300~6", "log:screenshot captured"); Stop-App

Store @(); Launch "window" @{ CAP_GPUI_AUTO_HOTKEY = "screenshotWindow" }; Start-Sleep 4
$r = (Get-Process -Id $note.Id).MainWindowHandle; [In]::SetCursorPos(400, 300); Start-Sleep -Milliseconds 600; Shot "window-picker"; Click 400 300
WaitLog "screenshot captured" 10 | Out-Null; Start-Sleep 2; Check @("file:png", "log:screenshot captured"); Stop-App

Store @("screenshotCapture.selfTimerSeconds=3"); Launch "timer" @{ CAP_GPUI_AUTO_HOTKEY = "screenshotSelfTimer" }; Start-Sleep 4; Drag 600 300 900 500
Start-Sleep 1; Shot "timer-countdown"; WaitLog "screenshot captured" 8 | Out-Null; Start-Sleep 2; Check @("file:png", "log:self-timer fired"); Stop-App

Store @(); Launch "aio" @{ CAP_GPUI_AUTO_HOTKEY = "screenshotAllInOne" }; Start-Sleep 4; Shot "aio-hud"; Drag 600 300 1000 600; Start-Sleep -Milliseconds 500; Key 0x41
WaitLog "screenshot captured" 8 | Out-Null; Start-Sleep 2; Check @("log:All-In-One opened", "file:png"); Stop-App

Set-Clipboard -Value "none"
Add-Type @"
using System; using System.Runtime.InteropServices;
public static class Wn { [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int hh, bool r);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h); }
"@
Store @(); Launch "text" @{ CAP_GPUI_AUTO_HOTKEY = "screenshotText" }
# The debug build's console opens on top of Notepad; bring Notepad (with the text) forward before the hotkey fires.
Start-Sleep -Milliseconds 900; $nh = (Get-Process -Id $note.Id).MainWindowHandle; [Wn]::MoveWindow($nh, 0, 0, 1100, 420, $true) | Out-Null
(New-Object -ComObject WScript.Shell).AppActivate($note.Id) | Out-Null; [Wn]::SetForegroundWindow($nh) | Out-Null
Start-Sleep 3; Drag 10 60 1000 140; Start-Sleep 5; Shot "text"
"text-clipboard`t$(if ((Get-Clipboard) -match 'quick brown|harness line two') { 'PASS' } else { 'FAIL' })`tclipboard=$((Get-Clipboard) -join ' ')`t" | Add-Content $Res
"text`tINFO`t$((Select-String -Path $script:Log, "$($script:Log).err" -Pattern 'capture text.{0,60}' | Select-Object -Last 2 | ForEach-Object { $_.Matches.Value }) -join ' ')`t" | Add-Content $Res; Stop-App
Store @(); Launch "scroll" @{ CAP_GPUI_AUTO_HOTKEY = "screenshotScrolling" }; Start-Sleep 4; Shot "scroll"
"scrolling`tINFO`t$((Select-String -Path $script:Log, "$($script:Log).err" -Pattern 'scrolling capture.{0,60}' | Select-Object -Last 2 | ForEach-Object { $_.Matches.Value }) -join ' ')`t" | Add-Content $Res; Stop-App

Store @("screenshot_after_capture.save=false"); Launch "card" @{ CAP_GPUI_AUTO_HOTKEY = "screenshotDisplay"; CAP_GPUI_AUTO_SCREENSHOT_CARD = "hover,save,wait,restore,wait,key:copy,wait" }
Start-Sleep 14; Shot "card-after"; Check @("log:screenshot card auto action", "file:png"); Stop-App

$newest = Get-ChildItem "$P\appdata\screenshots" -Directory | Sort-Object LastWriteTime | Select-Object -Last 1
Store @(); Launch "pin" @{ CAP_GPUI_AUTO_PIN = (Join-Path $newest.FullName "original.png"); CAP_GPUI_AUTO_PIN_STEPS = "log;wait:500;log"; CAP_GPUI_AUTO_PIN_LOG = (Join-Path $Out "pin.log") }
Start-Sleep 6; Shot "pin"; Check @("log:screenshot pinned"); Stop-App

Store @(); Launch "history" @{ CAP_GPUI_AUTO_HOTKEY = "openCaptureHistory" }; Start-Sleep 5; Shot "history"; Check @("log:capture history opened"); Stop-App

Store @(); Launch "editor" @{ CAP_GPUI_AUTO_SCREENSHOT_EDITOR = "1" }; Start-Sleep 8; Shot "editor"; Key 0x53 @(0x11); Start-Sleep 3; Shot "editor-saved"
Check @("nolog:screenshot render failed"); Stop-App

foreach ($spec in @(@("jpeg", "jpg"), @("webp", "webp"))) {
  Store @("screenshot_output.fileFormat=`"$($spec[0])`"", "screenshot_output.jpegQuality=80"); Launch "out-$($spec[0])" @{ CAP_GPUI_AUTO_HOTKEY = "screenshotDisplay" }
  WaitLog "screenshot saved" 20 | Out-Null; Start-Sleep 1; Check @("file:$($spec[1])", "log:screenshot saved"); Stop-App
}
Store @("screenshot_output.addBorder=true", "screenshot_output.fileNameTemplate=`"e2e %y-%m-%d %H.%M.%S`""); Launch "out-border" @{ CAP_GPUI_AUTO_HOTKEY = "screenshotDisplay" }
WaitLog "screenshot saved" 20 | Out-Null; Start-Sleep 1; Check @("file:png", "border", "name:e2e 20", "size:$($SW + 2)x$($SH + 2)~0"); Stop-App
Get-ChildItem "$P\export" | Select-Object Name, Length | Format-Table | Out-File (Join-Path $Out "export-files.txt")
Stop-Process -Id $note.Id -Force -ErrorAction SilentlyContinue
Get-Content $Res
