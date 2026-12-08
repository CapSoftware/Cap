# s3upd-win.ps1: scratch-only driver for the update-dialog rows on hosted Windows (S3 test, never in a PR).
#   press <pid> <name>   invoke the first element of the process named <name> (UI Automation)
#   dialogs <pid>        one line per top-level window of the process: its name and the texts and buttons in it
#   clickrel <pid> <window name> <dx> <dy from bottom>   click a point of that window's client area
param([string]$cmd, [string]$procId, [string]$name, [string]$dx, [string]$dyb)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$A = [System.Windows.Automation.AutomationElement]
$byPid = New-Object System.Windows.Automation.PropertyCondition($A::ProcessIdProperty, [int]$procId)
$windows = $A::RootElement.FindAll([System.Windows.Automation.TreeScope]::Children, $byPid)
switch ($cmd) {
  'press' {
    $byName = New-Object System.Windows.Automation.PropertyCondition($A::NameProperty, $name)
    foreach ($w in $windows) {
      $hit = $w.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $byName)
      if ($hit) {
        $pattern = $null
        if ($hit.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)) { $pattern.Invoke(); "pressed $name"; return }
        $r = $hit.Current.BoundingRectangle
        if (-not $r.IsEmpty) {
          Add-Type -Namespace S3 -Name Mouse -MemberDefinition '[DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y); [DllImport("user32.dll")] public static extern void mouse_event(uint f, int x, int y, uint d, UIntPtr e);'
          $x = [int]($r.X + $r.Width / 2); $y = [int]($r.Y + $r.Height / 2)
          [void][S3.Mouse]::SetCursorPos($x, $y); Start-Sleep -Milliseconds 120
          [S3.Mouse]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 60
          [S3.Mouse]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)
          "clicked $name at $x,$y"; return
        }
      }
    }
    "no $name"
  }
  'clickrel' {
    Add-Type -Namespace S3 -Name Win -MemberDefinition '[StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; } [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; } [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r); [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT p); [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y); [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h); [DllImport("user32.dll")] public static extern void mouse_event(uint f, int x, int y, uint d, UIntPtr e);'
    foreach ($w in $windows) {
      if ($w.Current.Name -ne $name) { continue }
      $h = [IntPtr]$w.Current.NativeWindowHandle
      $r = New-Object S3.Win+RECT; [void][S3.Win]::GetClientRect($h, [ref]$r)
      $p = New-Object S3.Win+POINT; $p.X = [int]$dx; $p.Y = ($r.B - $r.T) - [int]$dyb
      [void][S3.Win]::ClientToScreen($h, [ref]$p)
      [void][S3.Win]::SetForegroundWindow($h); Start-Sleep -Milliseconds 300
      [void][S3.Win]::SetCursorPos($p.X, $p.Y); Start-Sleep -Milliseconds 150
      [S3.Win]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 60
      [S3.Win]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)
      "clicked $name client ($dx, h-$dyb) at $($p.X),$($p.Y)"; return
    }
    "no window $name"
  }
  'dialogs' {
    foreach ($w in $windows) {
      $texts = @()
      foreach ($e in $w.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)) {
        $type = $e.Current.ControlType.ProgrammaticName
        if ($e.Current.Name -and ($type -eq 'ControlType.Text' -or $type -eq 'ControlType.Button')) {
          if ($type -eq 'ControlType.Button') { $texts += "[" + $e.Current.Name + "]" } else { $texts += $e.Current.Name }
        }
      }
      "window `"$($w.Current.Name)`": " + ($texts -join ' | ')
    }
  }
}
