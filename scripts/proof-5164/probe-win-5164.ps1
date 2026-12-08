param(
    [string]$ExePath = "",
    [string]$IcoPath = "",
    [string]$OutDir = "",
    [string]$VerifyScript = "",
    [switch]$CheckOnly
)

$ErrorActionPreference = "Stop"

Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes

Add-Type -TypeDefinition @"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class WinIcons5164 {
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern int GetSystemMetrics(int nIndex);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowW(string lpClassName, string lpWindowName);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowExW(IntPtr hWndParent, IntPtr hWndChildAfter, string lpszClass, string lpszWindow);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hWnd, out RECT lpRect);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr hWnd, StringBuilder lpString, int nMaxCount);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassNameW(IntPtr hWnd, StringBuilder lpClassName, int nMaxCount);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint dwFlags, uint dx, uint dy, uint dwData, UIntPtr dwExtraInfo);
    [DllImport("user32.dll")] public static extern uint SendInput(uint nInputs, INPUT[] pInputs, int cbSize);
    [DllImport("user32.dll")] public static extern void keybd_event(byte bVk, byte bScan, uint dwFlags, UIntPtr dwExtraInfo);

    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }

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

    public const uint INPUT_KEYBOARD = 1;
    public const uint KEYEVENTF_KEYUP = 0x0002;
    public const uint MOUSEEVENTF_LEFTDOWN = 0x0002;
    public const uint MOUSEEVENTF_LEFTUP = 0x0004;

    public static string GetTitle(IntPtr hWnd) {
        var sb = new StringBuilder(512);
        GetWindowTextW(hWnd, sb, sb.Capacity);
        return sb.ToString();
    }

    public static string GetClass(IntPtr hWnd) {
        var sb = new StringBuilder(256);
        GetClassNameW(hWnd, sb, sb.Capacity);
        return sb.ToString();
    }

    public static int[] GetRect(IntPtr hWnd) {
        RECT r;
        if (!GetWindowRect(hWnd, out r)) return new int[] { 0, 0, 0, 0 };
        return new int[] { r.Left, r.Top, r.Right - r.Left, r.Bottom - r.Top };
    }

    public static IntPtr FindWindowByPid(int pid, int minW, int minH) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((hWnd, lParam) => {
            if (!IsWindowVisible(hWnd)) return true;
            uint wpid;
            GetWindowThreadProcessId(hWnd, out wpid);
            if ((int)wpid != pid) return true;
            RECT r;
            if (!GetWindowRect(hWnd, out r)) return true;
            if ((r.Right - r.Left) < minW || (r.Bottom - r.Top) < minH) return true;
            found = hWnd;
            return false;
        }, IntPtr.Zero);
        return found;
    }

    public static string[] ListVisibleTopWindows() {
        var list = new List<string>();
        EnumWindows((hWnd, lParam) => {
            if (!IsWindowVisible(hWnd)) return true;
            RECT r;
            if (!GetWindowRect(hWnd, out r)) return true;
            int w = r.Right - r.Left;
            int h = r.Bottom - r.Top;
            if (w <= 0 || h <= 0) return true;
            string cls = GetClass(hWnd);
            string title = GetTitle(hWnd);
            list.Add(cls + "|" + title + "|" + r.Left + "," + r.Top + "," + w + "," + h);
            return true;
        }, IntPtr.Zero);
        return list.ToArray();
    }

    public static IntPtr FindVisibleWindowByClasses(string[] classes) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((hWnd, lParam) => {
            if (!IsWindowVisible(hWnd)) return true;
            string cls = GetClass(hWnd);
            foreach (string wanted in classes) {
                if (cls.Equals(wanted, StringComparison.OrdinalIgnoreCase)) {
                    RECT r;
                    if (GetWindowRect(hWnd, out r) && (r.Right - r.Left) > 40 && (r.Bottom - r.Top) > 40) {
                        found = hWnd;
                        return false;
                    }
                }
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static void SendKey(ushort vk, ushort scan, bool keyUp) {
        var inp = new INPUT[1];
        inp[0] = new INPUT {
            type = INPUT_KEYBOARD,
            U = new InputUnion {
                ki = new KEYBDINPUT {
                    wVk = vk,
                    wScan = scan,
                    dwFlags = keyUp ? KEYEVENTF_KEYUP : 0
                }
            }
        };
        SendInput(1, inp, Marshal.SizeOf(typeof(INPUT)));
    }
}
"@

if ($CheckOnly) {
    Write-Host "CHECK_ONLY_OK"
    exit 0
}

[WinIcons5164]::SetProcessDPIAware() | Out-Null

$Exe = (Resolve-Path $ExePath).Path
$Ico = (Resolve-Path $IcoPath).Path
New-Item -ItemType Directory -Force -Path "$OutDir\logs" | Out-Null
$Out = (Resolve-Path $OutDir).Path

$ScreenW = [WinIcons5164]::GetSystemMetrics(0)
$ScreenH = [WinIcons5164]::GetSystemMetrics(1)
Write-Host "SCREEN=${ScreenW}x${ScreenH}"

function Capture-Rect([int]$x, [int]$y, [int]$w, [int]$h, [string]$path) {
    $cx = [Math]::Max(0, [Math]::Min($x, $ScreenW - 1))
    $cy = [Math]::Max(0, [Math]::Min($y, $ScreenH - 1))
    $cw = [Math]::Max(1, [Math]::Min($w, $ScreenW - $cx))
    $ch = [Math]::Max(1, [Math]::Min($h, $ScreenH - $cy))
    $bmp = New-Object System.Drawing.Bitmap($cw, $ch)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($cx, $cy, 0, 0, $bmp.Size)
    $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose()
    $bmp.Dispose()
}

function Save-ZoomedCrop([string]$srcPath, [int]$rx, [int]$ry, [int]$rw, [int]$rh, [int]$scale, [string]$dstPath) {
    $src = [System.Drawing.Bitmap]::FromFile($srcPath)
    try {
        $cx = [Math]::Max(0, [Math]::Min($rx, $src.Width - 1))
        $cy = [Math]::Max(0, [Math]::Min($ry, $src.Height - 1))
        $cw = [Math]::Max(1, [Math]::Min($rw, $src.Width - $cx))
        $ch = [Math]::Max(1, [Math]::Min($rh, $src.Height - $cy))
        $dst = New-Object System.Drawing.Bitmap(($cw * $scale), ($ch * $scale))
        $g = [System.Drawing.Graphics]::FromImage($dst)
        $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::NearestNeighbor
        $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::Half
        $srcRect = New-Object System.Drawing.Rectangle($cx, $cy, $cw, $ch)
        $dstRect = New-Object System.Drawing.Rectangle(0, 0, $dst.Width, $dst.Height)
        $g.DrawImage($src, $dstRect, $srcRect, [System.Drawing.GraphicsUnit]::Pixel)
        $dst.Save($dstPath, [System.Drawing.Imaging.ImageFormat]::Png)
        $g.Dispose()
        $dst.Dispose()
    } finally {
        $src.Dispose()
    }
}

function Click-Point([int]$x, [int]$y) {
    [WinIcons5164]::SetCursorPos($x, $y) | Out-Null
    Start-Sleep -Milliseconds 80
    [WinIcons5164]::mouse_event([WinIcons5164]::MOUSEEVENTF_LEFTDOWN, 0, 0, 0, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds 50
    [WinIcons5164]::mouse_event([WinIcons5164]::MOUSEEVENTF_LEFTUP, 0, 0, 0, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds 80
}

function Wait-Win([int]$pidVal, [int]$minW, [int]$minH, [int]$timeoutMs) {
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt $timeoutMs) {
        $h = [WinIcons5164]::FindWindowByPid($pidVal, $minW, $minH)
        if ($h -ne [IntPtr]::Zero) { return $h }
        Start-Sleep -Milliseconds 100
    }
    return [IntPtr]::Zero
}

function Find-UiaDescendants([IntPtr]$hwnd) {
    $items = @()
    if ($hwnd -eq [IntPtr]::Zero) { return $items }
    try {
        $root = [System.Windows.Automation.AutomationElement]::FromHandle($hwnd)
        if (-not $root) { return $items }
        $all = $root.FindAll(
            [System.Windows.Automation.TreeScope]::Descendants,
            [System.Windows.Automation.Condition]::TrueCondition
        )
        foreach ($el in $all) {
            try {
                $name = $el.Current.Name
                $aid = $el.Current.AutomationId
                $cls = $el.Current.ClassName
                $r = $el.Current.BoundingRectangle
                if (-not [double]::IsInfinity($r.X) -and $r.Width -gt 0 -and $r.Height -gt 0) {
                    $items += [PSCustomObject]@{
                        Name = "$name"
                        AutomationId = "$aid"
                        ClassName = "$cls"
                        X = [int]$r.X
                        Y = [int]$r.Y
                        W = [int]$r.Width
                        H = [int]$r.Height
                    }
                }
            } catch {}
        }
    } catch {}
    return $items
}

$TablePath = Join-Path $Out "win-5164-table.txt"
$Report = New-Object System.Collections.Generic.List[string]
$Report.Add("PR #5164 Windows Real-App Icon Proof (head=1558117446f90e69c1538d7650a4a1e45a90d7e6)")
$Report.Add("screen=${ScreenW}x${ScreenH}")
$Failures = 0

$peReportPath = Join-Path $Out "pe-icon-verify.txt"
if (-not [string]::IsNullOrWhiteSpace($VerifyScript) -and (Test-Path $VerifyScript)) {
    & python $VerifyScript $Exe $Ico $peReportPath
    $peExit = $LASTEXITCODE
    $Report.Add("pe_resource_check_exit=$peExit")
    if ($peExit -ne 0) { $Failures++ }
    if (Test-Path $peReportPath) {
        foreach ($line in (Get-Content $peReportPath)) {
            $Report.Add("  $line")
        }
    }
}

try {
    $assocIcon = [System.Drawing.Icon]::ExtractAssociatedIcon($Exe)
    $assocBmp = $assocIcon.ToBitmap()
    $assocBmp.Save((Join-Path $Out "win-extracted-exe-icon.png"), [System.Drawing.Imaging.ImageFormat]::Png)
    $Report.Add("extract_associated_icon=$($assocBmp.Width)x$($assocBmp.Height)")
    $assocBmp.Dispose()
    $assocIcon.Dispose()
} catch {
    $Report.Add("extract_associated_icon=ERROR:$_")
    $Failures++
}

$notepad = $null
$cap = $null
$prof = Join-Path $Out "prof-5164"

try {
    $notepad = Start-Process -FilePath "notepad.exe" -PassThru
    $notepadWin = Wait-Win $notepad.Id 200 150 15000
    $Report.Add("notepad_hwnd=$notepadWin")

    New-Item -ItemType Directory -Force -Path "$prof\recordings", "$prof\logs" | Out-Null
    '{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"hideMenuBarIcon":false,"recordingCountdown":0,"theme":"dark","uiLanguage":"en"}}' | Set-Content -Path "$prof\store" -Encoding UTF8

    $env:CAP_GPUI_APP_DATA_DIR = $prof
    $env:CAP_GPUI_RECORDINGS_DIR = "$prof\recordings"
    $env:CAP_GPUI_LOG_DIR = "$prof\logs"
    $env:CAP_GPUI_TAURI_STORE = "$prof\store"
    $env:CAP_GPUI_AUTO_NO_MIC = "1"
    $env:CAP_GPUI_LOCALE = "en"
    Remove-Item Env:CAP_GPUI_NO_TRAY -ErrorAction SilentlyContinue
    Remove-Item Env:CAP_RENDER_FORCE_SOFTWARE_ADAPTER -ErrorAction SilentlyContinue
    $env:RUST_LOG = "cap_gpui=info"

    $cap = Start-Process -FilePath $Exe `
        -RedirectStandardOutput (Join-Path $Out "logs\cap.out.log") `
        -RedirectStandardError (Join-Path $Out "logs\cap.err.log") `
        -PassThru

    $capWin = Wait-Win $cap.Id 240 160 25000
    $Report.Add("cap_pid=$($cap.Id) cap_hwnd=$capWin")
    if ($capWin -eq [IntPtr]::Zero) {
        $Report.Add("ERROR: Cap main window did not appear")
        $Failures++
    } else {
        Start-Sleep -Milliseconds 3200
        Capture-Rect 0 0 $ScreenW $ScreenH (Join-Path $Out "win-desktop-full.png")

        $trayWnd = [WinIcons5164]::FindWindowW("Shell_TrayWnd", $null)
        $tr = if ($trayWnd -ne [IntPtr]::Zero) { [WinIcons5164]::GetRect($trayWnd) } else { @(0, ($ScreenH - 48), $ScreenW, 48) }
        if ($tr[2] -le 0 -or $tr[3] -le 0) { $tr = @(0, ($ScreenH - 48), $ScreenW, 48) }
        $Report.Add("taskbar_rect=$($tr[0]),$($tr[1]),$($tr[2]),$($tr[3])")

        $taskbarFull = Join-Path $Out "win-taskbar-full.png"
        Capture-Rect $tr[0] $tr[1] $tr[2] $tr[3] $taskbarFull

        $trayItems = Find-UiaDescendants $trayWnd
        $taskbarNames = ($trayItems | Where-Object { -not [string]::IsNullOrWhiteSpace($_.Name) } | ForEach-Object { $_.Name }) -join " | "
        $Report.Add("taskbar_uia_items=$taskbarNames")
        $capTaskBtn = $trayItems | Where-Object {
            $_.Name -like "*Cap*" -and $_.Y -ge $tr[1] -and $_.X -lt ($tr[0] + [int]($tr[2] * 0.78))
        } | Select-Object -First 1

        $taskbarZoom = Join-Path $Out "win-taskbar-cap-zoom.png"
        if ($capTaskBtn) {
            $Report.Add("taskbar_cap_button='$($capTaskBtn.Name)' rect=$($capTaskBtn.X),$($capTaskBtn.Y),$($capTaskBtn.W),$($capTaskBtn.H)")
            $rx = [Math]::Max(0, $capTaskBtn.X - $tr[0] - 28)
            $rw = [Math]::Min($tr[2] - $rx, $capTaskBtn.W + 56)
            Save-ZoomedCrop $taskbarFull $rx 0 $rw $tr[3] 4 $taskbarZoom
        } else {
            $Report.Add("taskbar_cap_button=fallback_tasklist")
            $mstask = [WinIcons5164]::FindWindowExW($trayWnd, [IntPtr]::Zero, "ReBarWindow32", $null)
            if ($mstask -ne [IntPtr]::Zero) {
                $mr = [WinIcons5164]::GetRect($mstask)
                $rx = [Math]::Max(0, $mr[0] - $tr[0])
                $rw = [Math]::Min($tr[2] - $rx, [Math]::Min(360, $mr[2]))
                Save-ZoomedCrop $taskbarFull $rx 0 $rw $tr[3] 3 $taskbarZoom
            } else {
                Save-ZoomedCrop $taskbarFull 120 0 360 $tr[3] 3 $taskbarZoom
            }
        }

        $notifyWnd = [WinIcons5164]::FindWindowExW($trayWnd, [IntPtr]::Zero, "TrayNotifyWnd", $null)
        $nr = if ($notifyWnd -ne [IntPtr]::Zero) { [WinIcons5164]::GetRect($notifyWnd) } else { @(($ScreenW - 340), $tr[1], 340, $tr[3]) }
        if ($nr[2] -le 0 -or $nr[3] -le 0) { $nr = @(($ScreenW - 340), $tr[1], 340, $tr[3]) }
        $Report.Add("tray_notify_rect=$($nr[0]),$($nr[1]),$($nr[2]),$($nr[3])")

        $trayAreaX = [Math]::Max(0, $nr[0] - 40)
        $trayAreaW = $ScreenW - $trayAreaX
        $trayAreaPath = Join-Path $Out "win-tray-area.png"
        Capture-Rect $trayAreaX $nr[1] $trayAreaW $nr[3] $trayAreaPath

        $notifyItems = Find-UiaDescendants $notifyWnd
        $notifyNames = ($notifyItems | Where-Object { -not [string]::IsNullOrWhiteSpace($_.Name) } | ForEach-Object { $_.Name }) -join " | "
        $Report.Add("tray_notify_uia_items=$notifyNames")

        $capTrayMain = $notifyItems | Where-Object { $_.Name -like "*Cap*" } | Select-Object -First 1
        if ($capTrayMain) {
            $Report.Add("tray_cap_in_main='$($capTrayMain.Name)' rect=$($capTrayMain.X),$($capTrayMain.Y),$($capTrayMain.W),$($capTrayMain.H)")
        }

        $chevronBtn = $notifyItems | Where-Object {
            $_.Name -like "*Notification Chevron*" -or $_.Name -like "*Show hidden icons*" -or $_.AutomationId -eq "1502"
        } | Select-Object -First 1
        $chevronPt = $null
        if ($chevronBtn) {
            $chevronPt = @(([int]($chevronBtn.X + $chevronBtn.W / 2)), ([int]($chevronBtn.Y + $chevronBtn.H / 2)))
            $Report.Add("tray_chevron=uia('$($chevronBtn.Name)') pt=$($chevronPt[0]),$($chevronPt[1])")
        } else {
            $btnHwnd = [WinIcons5164]::FindWindowExW($notifyWnd, [IntPtr]::Zero, "Button", $null)
            if ($btnHwnd -ne [IntPtr]::Zero) {
                $br = [WinIcons5164]::GetRect($btnHwnd)
                $chevronPt = @(([int]($br[0] + $br[2] / 2)), ([int]($br[1] + $br[3] / 2)))
                $Report.Add("tray_chevron=win32_button pt=$($chevronPt[0]),$($chevronPt[1])")
            } else {
                $chevronPt = @(($nr[0] + 12), ($nr[1] + [int]($nr[3] / 2)))
                $Report.Add("tray_chevron=coord_fallback pt=$($chevronPt[0]),$($chevronPt[1])")
            }
        }

        Click-Point $chevronPt[0] $chevronPt[1]
        Start-Sleep -Milliseconds 800

        $overflowWnd = [WinIcons5164]::FindWindowW("NotifyIconOverflowWindow", $null)
        $overflowVisible = ($overflowWnd -ne [IntPtr]::Zero) -and [WinIcons5164]::IsWindowVisible($overflowWnd)
        $overflowPath = Join-Path $Out "win-tray-overflow.png"
        $trayCapZoomPath = Join-Path $Out "win-tray-cap-zoom.png"
        $capTrayOverflow = $null

        if ($overflowVisible) {
            $or = [WinIcons5164]::GetRect($overflowWnd)
            $Report.Add("tray_overflow_rect=$($or[0]),$($or[1]),$($or[2]),$($or[3])")
            $ox = [Math]::Max(0, [Math]::Min($or[0], $nr[0]) - 24)
            $oy = [Math]::Max(0, $or[1] - 24)
            Capture-Rect $ox $oy ($ScreenW - $ox) ($ScreenH - $oy) $overflowPath

            $overflowItems = Find-UiaDescendants $overflowWnd
            $overflowNames = ($overflowItems | Where-Object { -not [string]::IsNullOrWhiteSpace($_.Name) } | ForEach-Object { $_.Name }) -join " | "
            $Report.Add("tray_overflow_uia_items=$overflowNames")

            $capTrayOverflow = $overflowItems | Where-Object { $_.Name -like "*Cap*" } | Select-Object -First 1
            if ($capTrayOverflow) {
                $Report.Add("tray_cap_in_overflow='$($capTrayOverflow.Name)' rect=$($capTrayOverflow.X),$($capTrayOverflow.Y),$($capTrayOverflow.W),$($capTrayOverflow.H)")
                Save-ZoomedCrop $overflowPath ($capTrayOverflow.X - $ox - 16) ($capTrayOverflow.Y - $oy - 16) ($capTrayOverflow.W + 32) ($capTrayOverflow.H + 32) 4 $trayCapZoomPath
            } else {
                Save-ZoomedCrop $overflowPath ($or[0] - $ox) ($or[1] - $oy) $or[2] $or[3] 4 $trayCapZoomPath
            }
        } else {
            $Report.Add("tray_overflow_visible=false")
            Capture-Rect ([Math]::Max(0, $nr[0] - 80)) ([Math]::Max(0, $nr[1] - 220)) ($ScreenW - [Math]::Max(0, $nr[0] - 80)) ($ScreenH - [Math]::Max(0, $nr[1] - 220)) $overflowPath
            if ($capTrayMain) {
                Save-ZoomedCrop $trayAreaPath ($capTrayMain.X - $trayAreaX - 16) 0 ($capTrayMain.W + 32) $nr[3] 4 $trayCapZoomPath
            } else {
                Save-ZoomedCrop $trayAreaPath 0 0 $trayAreaW $nr[3] 3 $trayCapZoomPath
            }
        }

        if (-not $capTrayMain -and -not $capTrayOverflow) {
            $Report.Add("WARNING: Cap tray item not found via UIA in either TrayNotifyWnd or NotifyIconOverflowWindow")
        }

        [WinIcons5164]::SendKey(0x1B, 0x01, $false)
        Start-Sleep -Milliseconds 50
        [WinIcons5164]::SendKey(0x1B, 0x01, $true)
        Start-Sleep -Milliseconds 400

        if ($notepadWin -ne [IntPtr]::Zero) {
            [WinIcons5164]::ShowWindow($notepadWin, 9) | Out-Null
            [WinIcons5164]::SetForegroundWindow($notepadWin) | Out-Null
            Start-Sleep -Milliseconds 300
        }
        [WinIcons5164]::ShowWindow($capWin, 9) | Out-Null
        [WinIcons5164]::SetForegroundWindow($capWin) | Out-Null
        Start-Sleep -Milliseconds 350

        $switcherClasses = @("MultitaskingViewFrame", "TaskSwitcherWnd", "XamlExplorerHostIslandWindow")
        $altTabPath = Join-Path $Out "win-alttab.png"
        $altTabZoomPath = Join-Path $Out "win-alttab-zoom.png"
        $switcherHwnd = [IntPtr]::Zero

        try {
            [WinIcons5164]::SendKey(0xA4, 0x38, $false)
            Start-Sleep -Milliseconds 100
            [WinIcons5164]::SendKey(0x09, 0x0F, $false)
            Start-Sleep -Milliseconds 60
            [WinIcons5164]::SendKey(0x09, 0x0F, $true)
            Start-Sleep -Milliseconds 480

            $switcherHwnd = [WinIcons5164]::FindVisibleWindowByClasses($switcherClasses)
            if ($switcherHwnd -eq [IntPtr]::Zero) {
                [WinIcons5164]::SendKey(0xA4, 0x38, $true)
                Start-Sleep -Milliseconds 250
                [WinIcons5164]::keybd_event(0x12, 0x38, 0, [UIntPtr]::Zero)
                Start-Sleep -Milliseconds 100
                [WinIcons5164]::keybd_event(0x09, 0x0F, 0, [UIntPtr]::Zero)
                Start-Sleep -Milliseconds 60
                [WinIcons5164]::keybd_event(0x09, 0x0F, 2, [UIntPtr]::Zero)
                Start-Sleep -Milliseconds 480
                $switcherHwnd = [WinIcons5164]::FindVisibleWindowByClasses($switcherClasses)
            }

            Capture-Rect 0 0 $ScreenW $ScreenH $altTabPath
            $topWins = [WinIcons5164]::ListVisibleTopWindows()
            $Report.Add("alttab_switcher_hwnd=$switcherHwnd")
            if ($switcherHwnd -ne [IntPtr]::Zero) {
                $sr = [WinIcons5164]::GetRect($switcherHwnd)
                $scls = [WinIcons5164]::GetClass($switcherHwnd)
                $Report.Add("alttab_switcher_class=$scls rect=$($sr[0]),$($sr[1]),$($sr[2]),$($sr[3])")
                Save-ZoomedCrop $altTabPath ($sr[0] - 24) ($sr[1] - 24) ($sr[2] + 48) ($sr[3] + 48) 2 $altTabZoomPath
            } else {
                $Report.Add("alttab_visible_windows=" + ($topWins -join " ; "))
                $cw = [Math]::Min(960, $ScreenW)
                $ch = [Math]::Min(460, $ScreenH)
                Save-ZoomedCrop $altTabPath ([int](($ScreenW - $cw) / 2)) ([int](($ScreenH - $ch) / 2)) $cw $ch 2 $altTabZoomPath
            }
        } finally {
            [WinIcons5164]::SendKey(0xA4, 0x38, $true)
            [WinIcons5164]::keybd_event(0x12, 0x38, 2, [UIntPtr]::Zero)
            Start-Sleep -Milliseconds 200
        }
    }
} finally {
    if ($cap -and -not $cap.HasExited) {
        try { $cap.Kill() } catch {}
    }
    if ($notepad -and -not $notepad.HasExited) {
        try { $notepad.Kill() } catch {}
    }
    Start-Sleep -Milliseconds 300
    Remove-Item -Recurse -Force $prof -ErrorAction SilentlyContinue
}

$Report.Add("failures=$Failures")
$Report | Set-Content -Path $TablePath -Encoding UTF8
Write-Host ""
Get-Content $TablePath
exit $Failures
