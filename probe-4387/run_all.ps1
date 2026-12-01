param([string]$Bins, [string]$Out, [string[]]$Variants)
# Windows twin of run_all.sh. The app is started with Start-Process so it gets
# the interactive desktop that CopyFromScreen sees.
$ErrorActionPreference = 'Continue'
$Here = Split-Path -Parent $MyInvocation.MyCommand.Path
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @"
using System.Runtime.InteropServices;
public static class Dpi { [DllImport("user32.dll")] public static extern bool SetProcessDPIAware(); }
"@
[Dpi]::SetProcessDPIAware() | Out-Null
function Shot([string]$Path) {
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
  $bmp.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
  $g.Dispose(); $bmp.Dispose()
}
$keys = @()
foreach ($v in $Variants) {
  $app = "$Bins\$v\cap-gpui.exe"
  if (-not (Test-Path $app)) { "no binary for $v"; continue }
  foreach ($line in Get-Content "$Here\scenarios.txt") {
    if ($line -match '^\s*(#|$)') { continue }
    $name, $theme, $lang, $envs, $wait = $line.Split('|')
    if ($env:ONLY -and (",$($env:ONLY)," -notlike "*,$name,*")) { continue }
    $prof = "$Out\$v\profiles\$name"
    New-Item -ItemType Directory -Force "$prof\recordings", "$prof\logs", "$prof\meetings", "$Out\$v\shots", "$Out\$v\logs" | Out-Null
    "{`"general_settings`":{`"hasCompletedOnboarding`":true,`"hasCompletedStartup`":true,`"enableNotifications`":false,`"enableTelemetry`":false,`"recordingCountdown`":0,`"theme`":`"$theme`",`"uiLanguage`":`"$lang`"},`"recording_start_safety`":{`"confirmBeforeRecordingWithoutMicrophone`":false}}" | Set-Content -Encoding ascii "$prof\store"
    '{"enabled": true, "setupCompleted": true}' | Set-Content -Encoding ascii "$prof\meetings\settings.json"
    foreach ($k in $keys) { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    $keys = @()
    foreach ($kv in $envs.Split(' ')) {
      if (-not $kv) { continue }
      if ($kv -eq 'EDITOR') {
        Copy-Item -Recurse "$Here\fixture\Probe.cap" "$prof\recordings\Probe.cap"
        $k = 'CAP_GPUI_AUTO_EDITOR'; $val = "$prof\recordings\Probe.cap"
      } else {
        $k, $val = $kv.Split('=', 2)
      }
      Set-Item "Env:$k" $val
      $keys += $k
    }
    $env:CAP_GPUI_APP_DATA_DIR = $prof; $env:CAP_GPUI_TAURI_STORE = "$prof\store"
    $env:CAP_GPUI_RECORDINGS_DIR = "$prof\recordings"; $env:CAP_GPUI_LOG_DIR = "$prof\logs"
    $env:CAP_GPUI_NO_TRAY = '1'; $env:CAP_GPUI_AUTO_NO_MIC = '1'; $env:RUST_LOG = 'warn,cap_gpui=info,cap_rendering=info,cap_editor=info'
    $p = Start-Process -PassThru -FilePath $app -RedirectStandardOutput "$Out\$v\logs\$name.out" -RedirectStandardError "$Out\$v\logs\$name.err"
    Start-Sleep -Seconds ([int]$wait + 14)
    Shot "$Out\$v\shots\$name.png"
    $p.Refresh()
    $(if ($p.HasExited) { "exited $($p.ExitCode)" } else { 'alive' }) | Set-Content "$Out\$v\logs\$name.alive"
    Copy-Item "$prof\store" "$Out\$v\logs\$name.store.json" -ErrorAction SilentlyContinue
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
    Start-Sleep -Seconds 2
    Get-Content "$prof\logs\*" -ErrorAction SilentlyContinue | Select-String 'panicked|ERROR' | Set-Content "$Out\$v\logs\$name.probe.txt"
    "$v $name done"
  }
}

# Native reference: WPF Fluent ComboBox, light and dark, closed and open.
if ($env:NATIVE_REF) {
  $ref = "$Here\native\wpf"
  dotnet build "$ref\Ref.csproj" -c Release -o "$Out\wpf-bin" 2>&1 | Select-Object -Last 3
  New-Item -ItemType Directory -Force "$Out\native" | Out-Null
  foreach ($scheme in 'light', 'dark') {
    foreach ($state in 'closed', 'open') {
      $p = Start-Process -PassThru -FilePath "$Out\wpf-bin\Ref.exe" -ArgumentList $scheme, $state -RedirectStandardOutput "$Out\native\wpf-$scheme-$state.txt"
      Start-Sleep -Seconds 8
      Shot "$Out\native\wpf-$scheme-$state.png"
      Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
      Start-Sleep -Seconds 1
    }
  }
}
exit 0
