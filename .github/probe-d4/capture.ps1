param([string]$Out)
# Finds cap-gpui's largest visible top-level window (the main window is hidden
# once Settings opens) and copies it: screen copy through GDI first, then
# PrintWindow. Hosted Windows runners have no window capture API.
$ErrorActionPreference = 'Stop'
try {
  Add-Type @"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
public class D4Win {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint flags);
  [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int attr, out RECT r, int size);
  public static List<IntPtr> Visible(uint pid) {
    var found = new List<IntPtr>();
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p); if (p == pid && IsWindowVisible(h)) found.Add(h); return true; }, IntPtr.Zero);
    return found;
  }
}
"@
  Add-Type -AssemblyName System.Drawing
  [D4Win]::SetProcessDPIAware() | Out-Null
  $proc = Get-Process -Name cap-gpui | Select-Object -First 1
  $best = [IntPtr]::Zero; $bestArea = 0; $bestRect = $null
  foreach ($h in [D4Win]::Visible([uint32]$proc.Id)) {
    $r = New-Object D4Win+RECT
    if ([D4Win]::DwmGetWindowAttribute($h, 9, [ref]$r, [System.Runtime.InteropServices.Marshal]::SizeOf($r)) -ne 0) { [D4Win]::GetWindowRect($h, [ref]$r) | Out-Null }
    $area = ($r.Right - $r.Left) * ($r.Bottom - $r.Top)
    "D4 window hwnd=$h rect=$($r.Left),$($r.Top),$($r.Right),$($r.Bottom)"
    if ($area -gt $bestArea) { $best = $h; $bestArea = $area; $bestRect = $r }
  }
  if ($bestArea -le 0) { throw "no visible cap-gpui window" }
  [D4Win]::SetForegroundWindow($best) | Out-Null
  Start-Sleep -Milliseconds 800
  $w = $bestRect.Right - $bestRect.Left; $hgt = $bestRect.Bottom - $bestRect.Top
  $bmp = New-Object System.Drawing.Bitmap $w, $hgt
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $how = "screen"
  try { $g.CopyFromScreen($bestRect.Left, $bestRect.Top, 0, 0, $bmp.Size) }
  catch {
    "D4 screen copy failed: $($_.Exception.Message)"
    $dc = $g.GetHdc(); [D4Win]::PrintWindow($best, $dc, 2) | Out-Null; $g.ReleaseHdc($dc); $how = "printwindow"
  }
  $bmp.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)
  "D4 capture via=$how hwnd=$best size=${w}x$hgt"
} catch {
  "D4 capture error: $($_.Exception.Message)"
  exit 1
}
