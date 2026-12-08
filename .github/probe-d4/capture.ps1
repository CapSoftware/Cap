param([long]$Hwnd, [string]$Out)
# Copies a window's visible bounds (DWM extended frame, no shadow) from the
# screen through GDI. Hosted Windows runners have no window capture API.
$ErrorActionPreference = 'Stop'
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class D4Win {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int attr, out RECT r, int size);
}
"@
Add-Type -AssemblyName System.Drawing
[D4Win]::SetProcessDPIAware() | Out-Null
$h = [IntPtr]$Hwnd
[D4Win]::SetForegroundWindow($h) | Out-Null
Start-Sleep -Milliseconds 800
$r = New-Object D4Win+RECT
$hr = [D4Win]::DwmGetWindowAttribute($h, 9, [ref]$r, [System.Runtime.InteropServices.Marshal]::SizeOf($r))
if ($hr -ne 0) { throw "DwmGetWindowAttribute failed: $hr" }
$w = $r.Right - $r.Left; $hgt = $r.Bottom - $r.Top
if ($w -le 0 -or $hgt -le 0) { throw "empty window rect" }
$bmp = New-Object System.Drawing.Bitmap $w, $hgt
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($r.Left, $r.Top, 0, 0, $bmp.Size)
$bmp.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)
"D4 capture hwnd=$Hwnd rect=$($r.Left),$($r.Top) ${w}x$hgt"
