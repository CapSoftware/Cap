# win.ps1 -Mode grab|union|dialog|answer -AppPid <pid> [-Out <png>] [-Button 1|2]
# grab: the client area of the process's largest visible window (window points = image pixels).
# union: the box around all its visible top-level windows (so a task dialog is in the shot).
# dialog: prints "dialog" if a task dialog (#32770) of the process is up, else "none".
# answer: clicks button 1 (IDOK, Replace) or 2 (IDCANCEL, Cancel) on that dialog via TDM_CLICK_BUTTON.
param([string]$Mode, [int]$AppPid, [string]$Out, [int]$Button)
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System; using System.Runtime.InteropServices; using System.Text;
public class CtWin {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT p);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
  public static string Cls(IntPtr h) { var s = new StringBuilder(256); GetClassName(h, s, 256); return s.ToString(); }
  public static IntPtr Dialog(uint want) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p);
      if (p == want && IsWindowVisible(h) && Cls(h) == "#32770") { found = h; return false; } return true; }, IntPtr.Zero);
    return found;
  }
  public static int[] Client(uint want) {
    IntPtr best = IntPtr.Zero; long area = 0;
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p); RECT r;
      if (p == want && IsWindowVisible(h) && Cls(h) != "#32770" && GetWindowRect(h, out r)) {
        long a = (long)(r.R - r.L) * (r.B - r.T); if (a > area) { area = a; best = h; } } return true; }, IntPtr.Zero);
    if (best == IntPtr.Zero) return null;
    RECT c; GetClientRect(best, out c); POINT o = new POINT(); ClientToScreen(best, ref o);
    return new int[] { o.X, o.Y, c.R - c.L, c.B - c.T };
  }
  public static int[] Union(uint want) {
    int[] best = null;
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p); RECT r;
      if (p == want && IsWindowVisible(h) && GetWindowRect(h, out r) && r.R > r.L && r.B > r.T) {
        if (best == null) best = new int[] { r.L, r.T, r.R, r.B };
        else { best[0] = Math.Min(best[0], r.L); best[1] = Math.Min(best[1], r.T); best[2] = Math.Max(best[2], r.R); best[3] = Math.Max(best[3], r.B); } }
      return true; }, IntPtr.Zero);
    if (best != null) { best[2] -= best[0]; best[3] -= best[1]; }
    return best;
  }
}
"@
function Save($r) {
  if ($null -eq $r) { "no window"; exit 1 }
  $bmp = New-Object System.Drawing.Bitmap $r[2], $r[3]
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($r[0], $r[1], 0, 0, $bmp.Size)
  $bmp.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)
  $g.Dispose(); $bmp.Dispose()
  "window $($r[0]),$($r[1]),$($r[2]),$($r[3])"
}
switch ($Mode) {
  "grab" { Save ([CtWin]::Client([uint32]$AppPid)) }
  "union" { Save ([CtWin]::Union([uint32]$AppPid)) }
  "dialog" { if ([CtWin]::Dialog([uint32]$AppPid) -ne [IntPtr]::Zero) { "dialog" } else { "none" } }
  "answer" {
    $d = [CtWin]::Dialog([uint32]$AppPid)
    if ($d -eq [IntPtr]::Zero) { "no dialog"; exit 1 }
    [void][CtWin]::SendMessage($d, 0x0466, [IntPtr]$Button, [IntPtr]::Zero)
    "clicked $Button"
  }
}
