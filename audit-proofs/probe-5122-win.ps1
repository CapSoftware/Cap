param(
    [Parameter(Mandatory = $true)][string]$AppBinary,
    [Parameter(Mandatory = $true)][string]$OutDir,
    [Parameter(Mandatory = $true)][string]$QrDir
)

$ErrorActionPreference = "Stop"
$App = (Resolve-Path $AppBinary).Path
$QrRoot = (Resolve-Path $QrDir).Path
New-Item -ItemType Directory -Force -Path "$OutDir\tools", "$OutDir\profile\recordings", "$OutDir\profile\logs" | Out-Null
$Out = (Resolve-Path $OutDir).Path

$ClockSrc = @"
using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Runtime.InteropServices;
using System.Windows.Forms;

public class ClockForm : Form {
    [DllImport("user32.dll")] static extern bool SetProcessDPIAware();
    private readonly PictureBox _pic;
    private readonly Label _label;
    private readonly Stopwatch _sw = Stopwatch.StartNew();
    private readonly string _nowPath;
    private readonly string _logPath;
    private readonly Image[] _frames;
    private int _lastIdx = -1;

    public ClockForm(string nowPath, string logPath, string qrDir) {
        _nowPath = nowPath;
        _logPath = logPath;
        _frames = new Image[200];
        for (int i = 0; i < 200; i++) {
            string p = Path.Combine(qrDir, string.Format("qr_{0:D3}.png", i));
            _frames[i] = Image.FromFile(p);
        }

        FormBorderStyle = FormBorderStyle.None;
        StartPosition = FormStartPosition.Manual;
        Bounds = new Rectangle(60, 60, 500, 540);
        BackColor = Color.White;
        Text = "CapClock5122";
        TopMost = true;
        ShowInTaskbar = true;

        _pic = new PictureBox {
            Bounds = new Rectangle(50, 40, 400, 400),
            SizeMode = PictureBoxSizeMode.Zoom,
            BackColor = Color.White,
            Image = _frames[0]
        };
        Controls.Add(_pic);

        _label = new Label {
            Text = "T=00000",
            ForeColor = Color.Black,
            BackColor = Color.White,
            Font = new Font("Consolas", 36f, FontStyle.Bold),
            Bounds = new Rectangle(50, 450, 400, 70),
            TextAlign = ContentAlignment.MiddleCenter
        };
        Controls.Add(_label);

        var timer = new Timer { Interval = 50 };
        timer.Tick += (s, e) => {
            long ms = _sw.ElapsedMilliseconds;
            int idx = (int)((ms / 100) % 200);
            int snapped = idx * 100;
            if (idx != _lastIdx) {
                _lastIdx = idx;
                _pic.Image = _frames[idx];
                string txt = string.Format("T={0:D5}", snapped);
                _label.Text = txt;
                File.WriteAllText(_nowPath, snapped.ToString());
                File.AppendAllText(_logPath, DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() + " " + txt + "\n");
            }
        };
        timer.Start();
        Shown += (s, e) => { Activate(); BringToFront(); };
    }

    [STAThread]
    public static void Main(string[] args) {
        SetProcessDPIAware();
        Application.EnableVisualStyles();
        Application.Run(new ClockForm(args[0], args[1], args[2]));
    }
}
"@

$ClockCs = Join-Path $Out "tools\clockwin.cs"
$ClockExe = Join-Path $Out "tools\clockwin.exe"
Set-Content -Path $ClockCs -Value $ClockSrc -Encoding UTF8

Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
using System.Threading;
public static class WinInput {
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint dwFlags, uint dx, uint dy, uint dwData, UIntPtr dwExtraInfo);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);
    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }

    public static bool HasLargeOverlay(int pid) {
        bool found = false;
        EnumWindows((hWnd, lParam) => {
            if (!IsWindowVisible(hWnd)) return true;
            uint wpid; GetWindowThreadProcessId(hWnd, out wpid);
            if ((int)wpid != pid) return true;
            RECT r; GetWindowRect(hWnd, out r);
            if ((r.Right - r.Left) >= 800 && (r.Bottom - r.Top) >= 500) {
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
[WinInput]::SetProcessDPIAware() | Out-Null

$csc = Get-ChildItem "$env:WINDIR\Microsoft.NET\Framework64\v4.*\csc.exe" | Select-Object -First 1
if (-not $csc) { throw "csc.exe not found" }
& $csc.FullName /nologo /target:winexe /r:System.Windows.Forms.dll /r:System.Drawing.dll /out:$ClockExe $ClockCs

$StoreJson = '{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false},"screenshotCapture":{"freezeScreen":true,"showMagnifier":false,"showCoordinates":false}}'
Set-Content -Path "$Out\profile\store" -Value $StoreJson -Encoding UTF8

Set-Clipboard -Value ""
$NowFile = Join-Path $Out "clock-now.txt"
$LogFile = Join-Path $Out "clock.log"
$AppOutLog = Join-Path $Out "app.out.log"
$AppErrLog = Join-Path $Out "app.err.log"

$ClockProc = Start-Process -FilePath $ClockExe -ArgumentList @($NowFile, $LogFile, $QrRoot) -PassThru
$AppProc = $null

try {
    for ($i = 0; $i -lt 50; $i++) {
        if (Test-Path $NowFile) { break }
        Start-Sleep -Milliseconds 100
    }
    if (-not (Test-Path $NowFile)) { throw "clockwin did not start" }
    Start-Sleep -Milliseconds 500

    # Capture desktop before freeze so we verify the QR code is visible at (60,60)-(560,600)
    $bmp = New-Object System.Drawing.Bitmap(700, 700)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen(0, 0, 0, 0, $bmp.Size)
    $bmp.Save((Join-Path $Out "desktop-before-freeze.png"), [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $bmp.Dispose()

    $env:CAP_GPUI_APP_DATA_DIR = "$Out\profile"
    $env:CAP_GPUI_RECORDINGS_DIR = "$Out\profile\recordings"
    $env:CAP_GPUI_LOG_DIR = "$Out\profile\logs"
    $env:CAP_GPUI_TAURI_STORE = "$Out\profile\store"
    $env:CAP_GPUI_AUTO_NO_MIC = "1"
    $env:CAP_GPUI_NO_TRAY = "1"
    $env:CAP_GPUI_LOCALE = "en"
    $env:CAP_GPUI_AUTO_HOTKEY = "captureTextWithLineBreaks"
    $env:RUST_LOG = "cap_gpui=info"

    $AppProc = Start-Process -FilePath $App -RedirectStandardOutput $AppOutLog -RedirectStandardError $AppErrLog -PassThru

    $opened = $false
    for ($i = 0; $i -lt 160; $i++) {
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

    Start-Sleep -Milliseconds 950
    $T1 = [int](Get-Content $NowFile -Raw).Trim()
    Write-Output "before_drag_release T1=${T1}ms (live_advance=$($T1 - $T0)ms)"

    # Drag strictly across the QR code box (70,70 -> 550,590)
    [WinInput]::Drag(70, 70, 550, 590, 16)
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
            Write-Output "VERDICT=PASS Copy Text read the frozen frame timestamp (matches T0, well behind live T1)"
            exit 0
        } else {
            Write-Output "VERDICT=FAIL Copy Text read a live/post-wait frame instead of the frozen T0 frame"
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
    Start-Sleep -Milliseconds 300
    if (Test-Path $AppOutLog) { Write-Output "--- APP STDOUT ---"; Get-Content $AppOutLog -Tail 30 }
    if (Test-Path $AppErrLog) { Write-Output "--- APP STDERR ---"; Get-Content $AppErrLog -Tail 30 }
}
