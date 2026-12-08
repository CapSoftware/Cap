# probe-5122-win.ps1 <app-binary> <out-dir>
#
# Audit 6 (#5122) — Copy Text uses the frozen screen frame on Windows when freezeScreen=true.
# Base FAIL: Copy Text ignores options.frozen and captures live screen after drag release,
#            so clipboard timestamp matches T1 (live, >= T0 + 800ms).
# Head PASS: Copy Text crops from the frozen frame captured when the overlay opened, so
#            clipboard timestamp matches T0 (frozen, <= T0 + 350ms and well behind T1).
param(
    [Parameter(Mandatory = $true)][string]$AppBinary,
    [Parameter(Mandatory = $true)][string]$OutDir
)

$ErrorActionPreference = "Stop"
$App = (Resolve-Path $AppBinary).Path
New-Item -ItemType Directory -Force -Path "$OutDir\tools", "$OutDir\profile\recordings", "$OutDir\profile\logs" | Out-Null
$Out = (Resolve-Path $OutDir).Path

$ClockSrc = @"
using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Windows.Forms;

public class ClockForm : Form {
    private readonly Label _label;
    private readonly Stopwatch _sw = Stopwatch.StartNew();
    private readonly string _nowPath;
    private readonly string _logPath;

    public ClockForm(string nowPath, string logPath) {
        _nowPath = nowPath;
        _logPath = logPath;
        FormBorderStyle = FormBorderStyle.None;
        StartPosition = FormStartPosition.Manual;
        Bounds = new Rectangle(120, 140, 560, 220);
        BackColor = Color.Black;
        Text = "CapClock5122";
        TopMost = false;

        _label = new Label {
            Text = "T=00000",
            ForeColor = Color.White,
            BackColor = Color.Black,
            Font = new Font("Consolas", 64f, FontStyle.Bold),
            Dock = DockStyle.Fill,
            TextAlign = ContentAlignment.MiddleCenter
        };
        Controls.Add(_label);

        var timer = new Timer { Interval = 50 };
        timer.Tick += (s, e) => {
            long ms = _sw.ElapsedMilliseconds;
            string txt = string.Format("T={0:D5}", ms);
            _label.Text = txt;
            string tmp = _nowPath + ".tmp";
            File.WriteAllText(tmp, ms.ToString());
            if (File.Exists(_nowPath)) File.Delete(_nowPath);
            File.Move(tmp, _nowPath);
            File.AppendAllText(_logPath, DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() + " " + txt + "\n");
        };
        timer.Start();
    }

    [STAThread]
    public static void Main(string[] args) {
        Application.EnableVisualStyles();
        Application.Run(new ClockForm(args[0], args[1]));
    }
}
"@

$ClockCs = Join-Path $Out "tools\clockwin.cs"
$ClockExe = Join-Path $Out "tools\clockwin.exe"
Set-Content -Path $ClockCs -Value $ClockSrc -Encoding UTF8

Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
using System.Threading;

public static class WinInput {
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint dwFlags, uint dx, uint dy, uint dwData, UIntPtr dwExtraInfo);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);
    [DllImport("user32.dll")] public static extern int GetSystemMetrics(int nIndex);

    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }

    public static bool HasLargeOverlay(int pid) {
        int sw = GetSystemMetrics(0);
        bool found = false;
        EnumWindows((hWnd, lParam) => {
            if (!IsWindowVisible(hWnd)) return true;
            uint wpid;
            GetWindowThreadProcessId(hWnd, out wpid);
            if ((int)wpid != pid) return true;
            RECT r;
            if (GetWindowRect(hWnd, out r) && (r.Right - r.Left) >= sw * 0.85) {
                found = true;
                return false;
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static void Drag(int x1, int y1, int x2, int y2, int steps) {
        SetCursorPos(x1, y1);
        Thread.Sleep(80);
        mouse_event(0x0002, 0, 0, 0, UIntPtr.Zero);
        Thread.Sleep(60);
        for (int i = 1; i <= steps; i++) {
            int x = x1 + (x2 - x1) * i / steps;
            int y = y1 + (y2 - y1) * i / steps;
            SetCursorPos(x, y);
            Thread.Sleep(18);
        }
        Thread.Sleep(60);
        mouse_event(0x0004, 0, 0, 0, UIntPtr.Zero);
    }
}
"@

$csc = Get-ChildItem "$env:WINDIR\Microsoft.NET\Framework64\v4.*\csc.exe" | Select-Object -First 1
if (-not $csc) { throw "csc.exe not found" }
& $csc.FullName /nologo /target:winexe /r:System.Windows.Forms.dll /r:System.Drawing.dll /out:$ClockExe $ClockCs

$StoreJson = '{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false},"screenshotCapture":{"freezeScreen":true,"showMagnifier":false,"showCoordinates":false}}'
Set-Content -Path "$Out\profile\store" -Value $StoreJson -Encoding UTF8

Set-Clipboard -Value ""
$NowFile = Join-Path $Out "clock-now.txt"
$LogFile = Join-Path $Out "clock.log"

$ClockProc = Start-Process -FilePath $ClockExe -ArgumentList @($NowFile, $LogFile) -PassThru
$AppProc = $null

try {
    for ($i = 0; $i -lt 40; $i++) {
        if (Test-Path $NowFile) { break }
        Start-Sleep -Milliseconds 100
    }
    if (-not (Test-Path $NowFile)) { throw "clockwin did not start" }
    Start-Sleep -Milliseconds 300

    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $App
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.EnvironmentVariables["CAP_GPUI_APP_DATA_DIR"] = "$Out\profile"
    $psi.EnvironmentVariables["CAP_GPUI_RECORDINGS_DIR"] = "$Out\profile\recordings"
    $psi.EnvironmentVariables["CAP_GPUI_LOG_DIR"] = "$Out\profile\logs"
    $psi.EnvironmentVariables["CAP_GPUI_TAURI_STORE"] = "$Out\profile\store"
    $psi.EnvironmentVariables["CAP_GPUI_AUTO_NO_MIC"] = "1"
    $psi.EnvironmentVariables["CAP_GPUI_NO_TRAY"] = "1"
    $psi.EnvironmentVariables["CAP_GPUI_LOCALE"] = "en"
    $psi.EnvironmentVariables["CAP_GPUI_AUTO_HOTKEY"] = "captureTextWithLineBreaks"
    $psi.EnvironmentVariables["RUST_LOG"] = "cap_gpui=info"

    $AppProc = [System.Diagnostics.Process]::Start($psi)

    $opened = $false
    for ($i = 0; $i -lt 140; $i++) {
        if ($AppProc.HasExited) { throw "cap-gpui exited before overlay opened" }
        if ([WinInput]::HasLargeOverlay($AppProc.Id)) {
            $opened = $true
            break
        }
        Start-Sleep -Milliseconds 50
    }
    if (-not $opened) { throw "Copy Text overlay did not appear" }

    $T0 = [int](Get-Content $NowFile -Raw).Trim()
    Write-Output "overlay_opened T0=${T0}ms"

    Start-Sleep -Milliseconds 850
    $T1 = [int](Get-Content $NowFile -Raw).Trim()
    Write-Output "before_drag_release T1=${T1}ms (live_advance=$($T1 - $T0)ms)"

    [WinInput]::Drag(135, 155, 665, 345, 16)
    $TAfter = [int](Get-Content $NowFile -Raw).Trim()
    Write-Output "after_drag_release T_after=${TAfter}ms"

    $Copied = ""
    for ($i = 0; $i -lt 60; $i++) {
        $Copied = Get-Clipboard -Raw -ErrorAction SilentlyContinue
        if ($Copied -and $Copied.Trim().Length -gt 0) { break }
        Start-Sleep -Milliseconds 100
    }
    Set-Content -Path "$Out\clipboard.txt" -Value $Copied -Encoding UTF8
    Write-Output "clipboard_text=$Copied"

    if ($Copied -match 'T\s*=\s*(\d{4,6})') {
        $TCopied = [int]$Matches[1]
        $deltaT0 = $TCopied - $T0
        $deltaT1 = $TCopied - $T1
        Write-Output "TIMESTAMPS T0=${T0}ms T1=${T1}ms T_after=${TAfter}ms T_copied=${TCopied}ms delta_from_T0=${deltaT0}ms delta_from_T1=${deltaT1}ms"
        if ($TCopied -le ($T0 + 350) -and ($T1 - $TCopied) -ge 450) {
            Write-Output "VERDICT=PASS Copy Text OCR read the frozen frame timestamp (matches T0, well behind live T1)"
            exit 0
        } else {
            Write-Output "VERDICT=FAIL Copy Text OCR read a live/post-wait frame instead of the frozen T0 frame"
            exit 1
        }
    } else {
        Write-Output "VERDICT=ERROR could not parse T=XXXXX timestamp from clipboard"
        exit 2
    }
}
finally {
    if ($AppProc -and -not $AppProc.HasExited) { try { $AppProc.Kill() } catch {} }
    if ($ClockProc -and -not $ClockProc.HasExited) { try { $ClockProc.Kill() } catch {} }
}
