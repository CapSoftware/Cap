param(
	[Parameter(Mandatory = $true)][string]$BaseBin,
	[Parameter(Mandatory = $true)][string]$HeadBin,
	[Parameter(Mandatory = $true)][string]$OutDir
)

$ErrorActionPreference = "Stop"
$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$Out = (Resolve-Path $OutDir).Path

Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public static class WinAuto {
	[DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
	[DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);
	[DllImport("user32.dll")] public static extern bool EnumChildWindows(IntPtr hWndParent, EnumWindowsProc lpEnumFunc, IntPtr lParam);
	[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);
	[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
	[DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);
	[DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
	[DllImport("user32.dll")] public static extern bool BringWindowToTop(IntPtr hWnd);
	[DllImport("user32.dll")] public static extern int GetClassName(IntPtr hWnd, StringBuilder lpClassName, int nMaxCount);
	[DllImport("user32.dll")] public static extern int GetWindowText(IntPtr hWnd, StringBuilder lpString, int nMaxCount);
	[DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
	[DllImport("user32.dll")] public static extern void mouse_event(uint dwFlags, uint dx, uint dy, uint dwData, UIntPtr dwExtraInfo);
	[DllImport("user32.dll")] public static extern void keybd_event(byte bVk, byte bScan, uint dwFlags, UIntPtr dwExtraInfo);
	[DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam);
	public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);
	[StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }

	public static IntPtr FindMain(int pid) {
		IntPtr found = IntPtr.Zero;
		EnumWindows((hWnd, lParam) => {
			if (!IsWindowVisible(hWnd)) return true;
			uint wpid; GetWindowThreadProcessId(hWnd, out wpid);
			if ((int)wpid != pid) return true;
			StringBuilder cls = new StringBuilder(128);
			GetClassName(hWnd, cls, cls.Capacity);
			if (cls.ToString() == "#32770") return true;
			RECT r; GetWindowRect(hWnd, out r);
			int w = r.Right - r.Left, h = r.Bottom - r.Top;
			if (w >= 280 && w <= 520 && h >= 350 && h <= 560) {
				found = hWnd;
				return false;
			}
			return true;
		}, IntPtr.Zero);
		return found;
	}

	public static IntPtr FindDialog(int pid) {
		IntPtr found = IntPtr.Zero;
		EnumWindows((hWnd, lParam) => {
			if (!IsWindowVisible(hWnd)) return true;
			uint wpid; GetWindowThreadProcessId(hWnd, out wpid);
			if ((int)wpid != pid) return true;
			StringBuilder cls = new StringBuilder(128);
			GetClassName(hWnd, cls, cls.Capacity);
			if (cls.ToString() == "#32770") {
				found = hWnd;
				return false;
			}
			return true;
		}, IntPtr.Zero);
		return found;
	}

	public static bool AcceptDialog(int pid) {
		IntPtr dlg = FindDialog(pid);
		if (dlg == IntPtr.Zero) return false;
		SetForegroundWindow(dlg);
		BringWindowToTop(dlg);
		Thread.Sleep(150);
		IntPtr yesBtn = IntPtr.Zero;
		EnumChildWindows(dlg, (child, lParam) => {
			StringBuilder cls = new StringBuilder(64);
			GetClassName(child, cls, cls.Capacity);
			if (cls.ToString().Equals("Button", StringComparison.OrdinalIgnoreCase)) {
				StringBuilder txt = new StringBuilder(64);
				GetWindowText(child, txt, txt.Capacity);
				string s = txt.ToString().Replace("&", "").Trim();
				if (s.Equals("Yes", StringComparison.OrdinalIgnoreCase) || s.Equals("OK", StringComparison.OrdinalIgnoreCase) || yesBtn == IntPtr.Zero) {
					yesBtn = child;
					if (s.Equals("Yes", StringComparison.OrdinalIgnoreCase)) return false;
				}
			}
			return true;
		}, IntPtr.Zero);
		if (yesBtn != IntPtr.Zero) {
			SendMessage(yesBtn, 0x00F5, IntPtr.Zero, IntPtr.Zero);
			Thread.Sleep(300);
			if (FindDialog(pid) == IntPtr.Zero) return true;
		}
		keybd_event(0x0D, 0, 0, UIntPtr.Zero);
		Thread.Sleep(50);
		keybd_event(0x0D, 0, 2, UIntPtr.Zero);
		Thread.Sleep(350);
		if (FindDialog(pid) == IntPtr.Zero) return true;
		keybd_event(0x20, 0, 0, UIntPtr.Zero);
		Thread.Sleep(50);
		keybd_event(0x20, 0, 2, UIntPtr.Zero);
		Thread.Sleep(350);
		return FindDialog(pid) == IntPtr.Zero;
	}

	public static void Click(int x, int y, bool right) {
		SetCursorPos(x, y);
		Thread.Sleep(90);
		uint down = right ? 0x0008u : 0x0002u;
		uint up = right ? 0x0010u : 0x0004u;
		mouse_event(down, 0, 0, 0, UIntPtr.Zero);
		Thread.Sleep(60);
		mouse_event(up, 0, 0, 0, UIntPtr.Zero);
	}

	public static void PressKey(byte vk) {
		keybd_event(vk, 0, 0, UIntPtr.Zero);
		Thread.Sleep(50);
		keybd_event(vk, 0, 2, UIntPtr.Zero);
	}
}
"@
[WinAuto]::SetProcessDPIAware() | Out-Null

function Write-CapStore([string]$Prof, [string]$Theme) {
	New-Item -ItemType Directory -Force -Path "$Prof\recordings", "$Prof\logs" | Out-Null
	$json = "{`"general_settings`":{`"hasCompletedOnboarding`":true,`"hasCompletedStartup`":true,`"didAskAboutUrlSchemeApi`":true,`"allowUrlSchemeApi`":true,`"enableNotifications`":false,`"enableTelemetry`":false,`"recordingCountdown`":0,`"theme`":`"$Theme`"},`"recording_settings`":{`"mode`":`"instant`",`"systemAudio`":false},`"recording_start_safety`":{`"confirmBeforeRecordingWithoutMicrophone`":false}}"
	Set-Content -Path "$Prof\store" -Value $json -Encoding UTF8
}

function Read-StoreVal([string]$Prof, [string]$Key) {
	try {
		$d = Get-Content -Path "$Prof\store" -Raw | ConvertFrom-Json
		$v = $d.recording_settings.$Key
		if ($null -eq $v) { return "" }
		return ($v.ToString()).ToLower()
	} catch {
		return ""
	}
}

function Capture-Win([IntPtr]$Hwnd, [string]$Path, [int]$Pad = 0) {
	$r = New-Object WinAuto+RECT
	[WinAuto]::GetWindowRect($Hwnd, [ref]$r) | Out-Null
	$w = $r.Right - $r.Left
	$h = $r.Bottom - $r.Top
	$x = [Math]::Max(0, $r.Left - $Pad)
	$y = [Math]::Max(0, $r.Top - $Pad)
	$bmp = New-Object System.Drawing.Bitmap(($w + 2 * $Pad), ($h + 2 * $Pad))
	$g = [System.Drawing.Graphics]::FromImage($bmp)
	$g.CopyFromScreen($x, $y, 0, 0, $bmp.Size)
	$bmp.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
	$g.Dispose()
	$bmp.Dispose()
	return $r
}

function Find-OcrText([string]$Png, [string]$Needle) {
	$out = & python "$ScriptDir\win_ocr.py" find $Png $Needle 2>$null
	if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($out)) { return $null }
	return ($out | ConvertFrom-Json)
}

function Dump-OcrText([string]$Png) {
	$out = & python "$ScriptDir\win_ocr.py" dump $Png 2>$null
	if ($null -eq $out) { return "" }
	return ($out -join "`n")
}

function Has-RecOptions([string]$Png) {
	$txt = Dump-OcrText $Png
	if ($txt -match "Countdown|Auto-zoom|Studio Sound|Capture keyboard|More recording") { return 1 }
	return 0
}

function Has-Toast([string]$Png) {
	$txt = Dump-OcrText $Png
	if ($txt -match "Incomplete recording|Recover|Discard") { return 1 }
	return 0
}

function Start-Cap([string]$Exe, [string]$Prof, [string]$LogBase) {
	$env:CAP_GPUI_APP_DATA_DIR = $Prof
	$env:CAP_GPUI_RECORDINGS_DIR = "$Prof\recordings"
	$env:CAP_GPUI_LOG_DIR = "$Prof\logs"
	$env:CAP_GPUI_TAURI_STORE = "$Prof\store"
	$env:CAP_GPUI_AUTO_NO_MIC = "1"
	$env:CAP_GPUI_NO_TRAY = "1"
	$env:CAP_GPUI_LOCALE = "en"
	$env:RUST_LOG = "cap_gpui=info"
	$p = Start-Process -FilePath $Exe -RedirectStandardOutput "$LogBase.out.log" -RedirectStandardError "$LogBase.err.log" -PassThru
	$h = [IntPtr]::Zero
	for ($i = 0; $i -lt 150; $i++) {
		$h = [WinAuto]::FindMain($p.Id)
		if ($h -ne [IntPtr]::Zero) { break }
		Start-Sleep -Milliseconds 100
	}
	if ($h -eq [IntPtr]::Zero) { throw "MainWindow not found for $Exe" }
	[WinAuto]::SetForegroundWindow($h) | Out-Null
	[WinAuto]::BringWindowToTop($h) | Out-Null
	Start-Sleep -Milliseconds 500
	return @{ Proc = $p; Hwnd = $h }
}

function Stop-Cap($App) {
	if ($null -ne $App -and $null -ne $App.Proc -and -not $App.Proc.HasExited) {
		$App.Proc.Kill()
	}
	Start-Sleep -Milliseconds 400
}

function Wait-Toast([IntPtr]$Hwnd, [string]$Png) {
	for ($i = 0; $i -lt 24; $i++) {
		[WinAuto]::SetForegroundWindow($Hwnd) | Out-Null
		$r = Capture-Win $Hwnd $Png 0
		$box = Find-OcrText $Png "Discard"
		if ($null -ne $box) { return @{ Rect = $r; Box = $box } }
		Start-Sleep -Milliseconds 500
	}
	return $null
}

$TablePath = Join-Path $Out "s1-s6-s7-win-table.txt"
Set-Content -Path $TablePath -Value @("| check | build | metrics |", "|---|---|---|") -Encoding UTF8

function Record-Row([string]$Check, [string]$Build, [string]$Metrics) {
	$line = "| $Check | $Build | $Metrics |"
	Write-Host $line
	Add-Content -Path $TablePath -Value $line -Encoding UTF8
}

$Builds = @(
	@{ Name = "base"; Exe = (Resolve-Path $BaseBin).Path },
	@{ Name = "head"; Exe = (Resolve-Path $HeadBin).Path }
)

foreach ($b in $Builds) {
	$bn = $b.Name
	$exe = $b.Exe
	Write-Host "================ WIN $bn ================"

	# --- S7 Windows clean Light & Dark stills ---
	foreach ($th in @("light", "dark")) {
		$prof = "$Out\prof-$bn-s7-$th"
		if (Test-Path $prof) { Remove-Item -Recurse -Force $prof }
		Write-CapStore $prof $th
		$app = Start-Cap $exe $prof "$Out\s7-$bn-$th"
		Start-Sleep -Milliseconds 1500
		$r = Capture-Win $app.Hwnd "$Out\s7-win-$bn-$th.png" 16
		$w = $r.Right - $r.Left; $ht = $r.Bottom - $r.Top
		Record-Row "S7 still ($th)" $bn "file=s7-win-$bn-$th.png geom=${w}x${ht}"
		Stop-Cap $app
	}

	# --- S1a(1) Discard + S1a(4) Post-dismiss ---
	$prof = "$Out\prof-$bn-s1a-discard"
	if (Test-Path $prof) { Remove-Item -Recurse -Force $prof }
	Write-CapStore $prof "light"
	& python "$ScriptDir\seed_incomplete.py" "$prof\recordings" | Out-Null
	$app = Start-Cap $exe $prof "$Out\s1a-$bn-discard"
	$tw = Wait-Toast $app.Hwnd "$Out\s1a-win-$bn-before-discard.png"
	if ($null -ne $tw) {
		$r = $tw.Rect
		$dx = [int]($r.Left + $tw.Box.cx)
		$dy = [int]($r.Top + $tw.Box.cy)
		[WinAuto]::SetForegroundWindow($app.Hwnd) | Out-Null
		[WinAuto]::Click($dx, $dy, $false)
		Start-Sleep -Milliseconds 1000
		for ($try = 0; $try -lt 6; $try++) {
			if ([WinAuto]::AcceptDialog($app.Proc.Id)) { break }
			Start-Sleep -Milliseconds 300
		}
		Start-Sleep -Milliseconds 1800
		[WinAuto]::SetForegroundWindow($app.Hwnd) | Out-Null
		Start-Sleep -Milliseconds 400
		$r2 = Capture-Win $app.Hwnd "$Out\s1a-win-$bn-after-discard.png" 0
		$rem = (Get-ChildItem "$prof\recordings" -Filter "*.cap" -ErrorAction SilentlyContinue | Measure-Object).Count
		$recOpt = Has-RecOptions "$Out\s1a-win-$bn-after-discard.png"
		$sysAud = Read-StoreVal $prof "systemAudio"
		$toastPres = Has-Toast "$Out\s1a-win-$bn-after-discard.png"
		Record-Row "S1a(1) Discard" $bn "click=($dx,$dy) remaining_caps=$rem rec_options_opened=$recOpt sys_audio=$sysAud toast_present=$toastPres"

		# S1a(4) Post-dismiss
		$prePop = $recOpt
		if ($prePop -eq 1) {
			[WinAuto]::SetForegroundWindow($app.Hwnd) | Out-Null
			[WinAuto]::PressKey(0x1B)
			Start-Sleep -Milliseconds 600
		}
		$gearX = $r2.Right - 34
		$gearY = $r2.Bottom - 33
		[WinAuto]::SetForegroundWindow($app.Hwnd) | Out-Null
		[WinAuto]::Click($gearX, $gearY, $false)
		Start-Sleep -Milliseconds 800
		Capture-Win $app.Hwnd "$Out\s1a-win-$bn-postdismiss-gear.png" 0 | Out-Null
		$gearOpen = Has-RecOptions "$Out\s1a-win-$bn-postdismiss-gear.png"
		[WinAuto]::PressKey(0x1B)
		Start-Sleep -Milliseconds 600
		Capture-Win $app.Hwnd "$Out\s1a-win-$bn-postdismiss-esc.png" 0 | Out-Null
		$escStill = Has-RecOptions "$Out\s1a-win-$bn-postdismiss-esc.png"
		$sysBefore = Read-StoreVal $prof "systemAudio"
		[WinAuto]::Click($r2.Left + 140, $r2.Bottom - 33, $false)
		Start-Sleep -Milliseconds 700
		$sysAfter = Read-StoreVal $prof "systemAudio"
		$rowFlip = if ($sysBefore -ne $sysAfter) { 1 } else { 0 }
		Record-Row "S1a(4) Post-dismiss" $bn "preexisting_popover=$prePop gear_first_click_opens=$gearOpen esc_closed=$(1 - $escStill) sys_audio_first_click=$rowFlip"
	} else {
		Record-Row "S1a(1) Discard" $bn "ERROR=toast_timeout"
	}
	Stop-Cap $app

	# --- S1a(2) Recover ---
	$prof = "$Out\prof-$bn-s1a-recover"
	if (Test-Path $prof) { Remove-Item -Recurse -Force $prof }
	Write-CapStore $prof "light"
	& python "$ScriptDir\seed_incomplete.py" "$prof\recordings" | Out-Null
	$app = Start-Cap $exe $prof "$Out\s1a-$bn-recover"
	$tw = Wait-Toast $app.Hwnd "$Out\s1a-win-$bn-before-recover.png"
	if ($null -ne $tw) {
		$r = $tw.Rect
		$rbox = Find-OcrText "$Out\s1a-win-$bn-before-recover.png" "Recover"
		if ($null -ne $rbox) {
			$rx = [int]($r.Left + $rbox.cx)
			$ry = [int]($r.Top + $rbox.cy)
			[WinAuto]::SetForegroundWindow($app.Hwnd) | Out-Null
			[WinAuto]::Click($rx, $ry, $false)
			for ($i = 0; $i -lt 20; $i++) {
				if (Test-Path "$prof\recordings\incomplete-demo.cap\content\output.mp4") { break }
				Start-Sleep -Milliseconds 500
			}
			Start-Sleep -Milliseconds 1000
			[WinAuto]::SetForegroundWindow($app.Hwnd) | Out-Null
			[WinAuto]::BringWindowToTop($app.Hwnd) | Out-Null
			Start-Sleep -Milliseconds 500
			Capture-Win $app.Hwnd "$Out\s1a-win-$bn-after-recover.png" 0 | Out-Null
			$mp4Ok = if ((Test-Path "$prof\recordings\incomplete-demo.cap\content\output.mp4") -and ((Get-Item "$prof\recordings\incomplete-demo.cap\content\output.mp4").Length -gt 0)) { 1 } else { 0 }
			$metaComp = if ((Get-Content "$prof\recordings\incomplete-demo.cap\recording-meta.json" -Raw) -match '"fps"') { 1 } else { 0 }
			$recOpt = Has-RecOptions "$Out\s1a-win-$bn-after-recover.png"
			$sysAud = Read-StoreVal $prof "systemAudio"
			$toastPres = Has-Toast "$Out\s1a-win-$bn-after-recover.png"
			Record-Row "S1a(2) Recover" $bn "click=($rx,$ry) output_mp4=$mp4Ok meta_complete=$metaComp rec_options_opened=$recOpt sys_audio=$sysAud toast_present=$toastPres"
		} else {
			Record-Row "S1a(2) Recover" $bn "ERROR=recover_btn_not_found"
		}
	} else {
		Record-Row "S1a(2) Recover" $bn "ERROR=toast_timeout"
	}
	Stop-Cap $app

	# --- S1a(3) Empty toast area ---
	$prof = "$Out\prof-$bn-s1a-empty"
	if (Test-Path $prof) { Remove-Item -Recurse -Force $prof }
	Write-CapStore $prof "light"
	& python "$ScriptDir\seed_incomplete.py" "$prof\recordings" | Out-Null
	$app = Start-Cap $exe $prof "$Out\s1a-$bn-empty"
	$tw = Wait-Toast $app.Hwnd "$Out\s1a-win-$bn-before-empty.png"
	if ($null -ne $tw) {
		$r = $tw.Rect
		$gearX = $r.Right - 34
		$gearY = $r.Bottom - 33
		$dx = [int]($r.Left + $tw.Box.cx)
		$dy = [int]($r.Top + $tw.Box.cy)
		if ([Math]::Abs($gearX - $dx) -lt 42 -and [Math]::Abs($gearY - $dy) -lt 26) {
			$ex = $r.Left + 110; $ey = $r.Bottom - 33; $tk = "over_sys_audio"
		} else {
			$ex = $gearX; $ey = $gearY; $tk = "over_gear"
		}
		[WinAuto]::SetForegroundWindow($app.Hwnd) | Out-Null
		[WinAuto]::Click($ex, $ey, $false)
		Start-Sleep -Milliseconds 900
		Capture-Win $app.Hwnd "$Out\s1a-win-$bn-after-empty-lclick.png" 0 | Out-Null
		$lRec = Has-RecOptions "$Out\s1a-win-$bn-after-empty-lclick.png"
		$lSys = Read-StoreVal $prof "systemAudio"
		$lToast = Has-Toast "$Out\s1a-win-$bn-after-empty-lclick.png"

		[WinAuto]::Click($ex, $ey, $true)
		Start-Sleep -Milliseconds 900
		Capture-Win $app.Hwnd "$Out\s1a-win-$bn-after-empty-rclick.png" 0 | Out-Null
		$rRec = Has-RecOptions "$Out\s1a-win-$bn-after-empty-rclick.png"
		$rSys = Read-StoreVal $prof "systemAudio"
		$rToast = Has-Toast "$Out\s1a-win-$bn-after-empty-rclick.png"
		Record-Row "S1a(3) Empty toast" $bn "target=$tk($ex,$ey) lclick(rec_opt=$lRec,sys_audio=$lSys,toast=$lToast) rclick(rec_opt=$rRec,sys_audio=$rSys,toast=$rToast)"
	} else {
		Record-Row "S1a(3) Empty toast" $bn "ERROR=toast_timeout"
	}
	Stop-Cap $app

	# --- S6 Windows Light & Dark stills + click-through scrim + Escape ---
	$prof = "$Out\prof-$bn-s6-light"
	if (Test-Path $prof) { Remove-Item -Recurse -Force $prof }
	Write-CapStore $prof "light"
	$app = Start-Cap $exe $prof "$Out\s6-$bn-light"
	Start-Sleep -Milliseconds 1800
	$r = Capture-Win $app.Hwnd "$Out\s6-win-$bn-before-open.png" 0
	$mbox = Find-OcrText "$Out\s6-win-$bn-before-open.png" "Instant mode"
	$gearX = $r.Right - 34
	$gearY = $r.Bottom - 33
	[WinAuto]::SetForegroundWindow($app.Hwnd) | Out-Null
	[WinAuto]::Click($gearX, $gearY, $false)
	Start-Sleep -Milliseconds 900
	Capture-Win $app.Hwnd "$Out\s6-win-$bn-light.png" 16 | Out-Null
	$s6Open = Has-RecOptions "$Out\s6-win-$bn-light.png"

	# Click System Audio row behind scrim
	[WinAuto]::Click($r.Left + 140, $r.Bottom - 33, $false)
	Start-Sleep -Milliseconds 800
	Capture-Win $app.Hwnd "$Out\s6-win-$bn-after-scrim-sysaudio.png" 0 | Out-Null
	$popStill1 = Has-RecOptions "$Out\s6-win-$bn-after-scrim-sysaudio.png"
	$ctSys = if ((Read-StoreVal $prof "systemAudio") -eq "true") { 1 } else { 0 }

	# Reopen popover and click Studio mode pill behind scrim
	[WinAuto]::Click($gearX, $gearY, $false)
	Start-Sleep -Milliseconds 800
	if ($null -ne $mbox) {
		$stX = [int]($r.Left + $mbox.cx)
		$stY = [int]($r.Top + $mbox.y1 - 22)
	} else {
		$stX = $r.Left + 292
		$stY = $r.Top + 81
	}
	[WinAuto]::Click($stX, $stY, $false)
	Start-Sleep -Milliseconds 800
	Capture-Win $app.Hwnd "$Out\s6-win-$bn-after-scrim-mode.png" 0 | Out-Null
	$popStill2 = Has-RecOptions "$Out\s6-win-$bn-after-scrim-mode.png"
	$ctMode = if ((Read-StoreVal $prof "mode") -eq "studio") { 1 } else { 0 }
	$ctAny = if ($ctSys -eq 1 -or $ctMode -eq 1) { 1 } else { 0 }

	# Reopen popover and press Escape
	[WinAuto]::Click($gearX, $gearY, $false)
	Start-Sleep -Milliseconds 800
	Capture-Win $app.Hwnd "$Out\s6-win-$bn-before-escape.png" 0 | Out-Null
	$beforeEsc = Has-RecOptions "$Out\s6-win-$bn-before-escape.png"
	[WinAuto]::PressKey(0x1B)
	Start-Sleep -Milliseconds 800
	Capture-Win $app.Hwnd "$Out\s6-win-$bn-after-escape.png" 0 | Out-Null
	$afterEsc = Has-RecOptions "$Out\s6-win-$bn-after-escape.png"
	Record-Row "S6 Scrim + Escape" $bn "popover_opened=$s6Open scrim_closed_sys=$(1 - $popStill1) ct_sys_audio=$ctSys scrim_closed_mode=$(1 - $popStill2) ct_mode=$ctMode click_through_opened=$ctAny esc_before=$beforeEsc esc_closed=$(1 - $afterEsc)"
	Stop-Cap $app

	$prof = "$Out\prof-$bn-s6-dark"
	if (Test-Path $prof) { Remove-Item -Recurse -Force $prof }
	Write-CapStore $prof "dark"
	$app = Start-Cap $exe $prof "$Out\s6-$bn-dark"
	Start-Sleep -Milliseconds 1800
	$r = Capture-Win $app.Hwnd "$Out\s6-win-$bn-dark-before.png" 0
	[WinAuto]::SetForegroundWindow($app.Hwnd) | Out-Null
	[WinAuto]::Click($r.Right - 34, $r.Bottom - 33, $false)
	Start-Sleep -Milliseconds 900
	Capture-Win $app.Hwnd "$Out\s6-win-$bn-dark.png" 16 | Out-Null
	$s6DarkOpen = Has-RecOptions "$Out\s6-win-$bn-dark.png"
	Record-Row "S6 Dark still" $bn "file=s6-win-$bn-dark.png popover_opened=$s6DarkOpen"
	Stop-Cap $app
}

Write-Host "================ SUMMARY TABLE ================"
Get-Content $TablePath
