# run_windows.ps1 -Bin <cap-gpui.exe> -Work <dir> -Arm <b|h> [-Only "a b"]: each case in cases.txt
# for the arm on the real app. Two VB-Audio cables (add_cable.ps1): A = "CABLE Output (VB-Audio
# Virtual Cable)" is the note's microphone, B = the "(2- ...)" one the backup; play.py loops the
# same speech into each cable's "Speakers" end; cable 3 is the default output (the room). With only one cable, B is cable 1 and only rows
# that need one input run. The microphone-in-use signal (consent store LastUsedTimeStop = 0 while
# held) is polled every 0.25 s.
param([string]$Bin, [string]$Work, [string]$Arm, [string]$Only = '')
$ErrorActionPreference = 'Continue'
$Here = $PSScriptRoot
$Models = $env:CAP_MEETINGS_MODELS
$ff = $env:FFMPEG
$py = (Get-Command python).Source
New-Item -ItemType Directory -Force $Work | Out-Null
function Epoch { [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds() }

$caps = @(Get-PnpDevice -Class AudioEndpoint | Where-Object { $_.FriendlyName -like 'CABLE Output*' -and $_.Status -eq 'OK' } | ForEach-Object { $_.FriendlyName } | Sort-Object)
$plays = @(Get-PnpDevice -Class AudioEndpoint | Where-Object { $_.FriendlyName -like 'Speakers (*VB-Audio Virtual Cable)' -and $_.Status -eq 'OK' } | ForEach-Object { $_.FriendlyName } | Sort-Object)
$capA = $caps | Where-Object { $_ -notlike '*(2- *' -and $_ -notlike '*(3- *' } | Select-Object -First 1
$capB = $caps | Where-Object { $_ -like '*(2- *' } | Select-Object -First 1
$playA = $plays | Where-Object { $_ -notlike '*(2- *' -and $_ -notlike '*(3- *' } | Select-Object -First 1
$playB = $plays | Where-Object { $_ -like '*(2- *' } | Select-Object -First 1
$two = [bool]$capB
if (-not $two) { $capB = $capA; $playB = $playA }
"captures: $($caps -join ' / ') ; playbacks: $($plays -join ' / ') ; two=$two" | Tee-Object -Append "$Work\summary.txt"
& $ff -v error -y -i "$Here\speech.ogg" -ac 1 -ar 48000 -c:a pcm_s16le "$Work\speech.wav"
& $ff -v error -y -f lavfi -i "anullsrc=r=48000:cl=mono" -t 60 -c:a pcm_s16le "$Work\zeros.wav"

$M = "$([Environment]::GetFolderPath('LocalApplicationData'))\so.cap.desktop\transcription_models"
New-Item -ItemType Directory -Force $M | Out-Null
Get-ChildItem $Models | ForEach-Object {
  if (Test-Path "$M\$($_.Name)") { return }
  if ($_.PSIsContainer) { cmd /c mklink /J "$M\$($_.Name)" $_.FullName | Out-Null } else { Copy-Item $_.FullName $M\ }
}
$consent = 'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone\NonPackaged\' + ($Bin -replace '\\', '#')

function Dev($k) { switch ($k) { 'A' { $capA } 'B' { $capB } 'NOPE' { 'Nope Mic' } default { '' } } }

function Run-Case($Name, $Secs, $Mic, $Backup, $MicAudio, $BackupAudio, $Envs) {
  $R = "$Work\$Name"
  Remove-Item -Recurse -Force $R -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Force "$R\data\meetings", "$R\logs" | Out-Null
  $micName = (Dev $Mic) -replace '\\', '\\'
  # BM_MAIN_MIC=1: the main window also has cable 1 selected (its feed open from launch).
  $mainMic = ''
  if ($env:BM_MAIN_MIC) { $mainMic = '"micName":"' + $capA + '"' }
  $backupJson = ''
  if ($Backup -ne '-') { $backupJson = ", `"backupMicrophone`": `"$(Dev $Backup)`"" }
  "{`"enabled`": true, `"setupCompleted`": true, `"notifications`": {`"scheduled`": false, `"detected`": false, `"leadSecs`": 120}, `"transcription`": {`"engine`": `"local`", `"live`": true}, `"recording`": {`"keepAudio`": true, `"microphone`": {`"kind`": `"named`", `"name`": `"$micName`"}$backupJson}}" | Set-Content -Encoding ascii "$R\data\meetings\settings.json"
  "{`"general_settings`":{`"hasCompletedOnboarding`":true,`"hasCompletedStartup`":true,`"enableNotifications`":false,`"enableTelemetry`":false,`"recordingCountdown`":0},`"recording_settings`":{$mainMic}}" | Set-Content -Encoding ascii "$R\data\store"
  $stop = 6 + [int]$Secs
  $targets = @()
  if ($MicAudio -eq 'speech') { $targets += $playA }
  if ($BackupAudio -eq 'speech' -and $Backup -ne '-' -and -not ($targets -contains $playB)) { $targets += $playB }
  if ($BackupAudio -eq 'speech' -and $Backup -eq '-' -and $two) { $targets += $playB }
  $players = $null
  "" | Set-Content "$R\marks.txt"
  if ($targets.Count -gt 0) {
    $pargs = @("`"$Here\play.py`"", "`"$Work\speech.wav`"") + ($targets | ForEach-Object { "`"$_`"" })
    $players = Start-Process -PassThru -FilePath $py -ArgumentList $pargs -RedirectStandardOutput "$R\players.out" -RedirectStandardError "$R\players.err"
    for ($i = 0; $i -lt 50; $i++) { if ((Get-Content "$R\players.out" -ErrorAction SilentlyContinue) -match '^players') { break }; Start-Sleep -Milliseconds 100 }
    $pl = (Get-Content "$R\players.out" -ErrorAction SilentlyContinue | Select-String '^players (\d+)').Matches
    if ($pl) { "players $($pl[0].Groups[1].Value)" | Add-Content "$R\marks.txt" } else { "players $(Epoch)" | Add-Content "$R\marks.txt" }
  } else { "players $(Epoch)" | Add-Content "$R\marks.txt" }
  # zeros: cable 1 (the system default input) is fed exact digital silence the whole case, so
  # nothing left in the cable from an earlier case's player can reach a reader.
  $zplayer = $null
  if ($MicAudio -eq 'zeros') {
    $zargs = @("`"$Here\play.py`"", "`"$Work\zeros.wav`"", "`"$playA`"")
    $zplayer = Start-Process -PassThru -FilePath $py -ArgumentList $zargs -RedirectStandardOutput "$R\zplayer.out" -RedirectStandardError "$R\zplayer.err"
  }
  Start-Sleep -Seconds 1
  "launch $(Epoch)" | Add-Content "$R\marks.txt"
  $env:CAP_GPUI_APP_DATA_DIR = "$R\data"; $env:CAP_GPUI_RECORDINGS_DIR = "$R\rec"; $env:CAP_GPUI_NO_TRAY = '1'; $env:CAP_GPUI_LOCALE = 'en'
  $env:CAP_GPUI_LOG_DIR = "$R\logs"; $env:CAP_GPUI_BM_STEPS = "start@6,stop@$stop"
  $env:RUST_LOG = 'warn,cap_gpui=info,cap_desktop_gpui=info,cap_meetings=info,cap_recording=info'
  Remove-Item Env:CAP_GPUI_MEETING_BACKUP_FAULT -ErrorAction SilentlyContinue
  foreach ($e in $Envs) { if ($e) { $k, $v = $e -split '=', 2; Set-Item "Env:$k" $v } }
  $p = Start-Process -PassThru -FilePath $Bin -RedirectStandardOutput "$R\app.out" -RedirectStandardError "$R\app.err"
  "pid $($p.Id)" | Add-Content "$R\marks.txt"
  $poll = Start-Job -ScriptBlock {
    param($key, $procId, $out)
    while (Get-Process -Id $procId -ErrorAction SilentlyContinue) {
      $n = 0
      $k = Get-ItemProperty $key -ErrorAction SilentlyContinue
      if ($k -and $k.LastUsedTimeStart -gt 0 -and $k.LastUsedTimeStop -eq 0) { $n = 1 }
      "$([DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()) $n" | Add-Content $out
      Start-Sleep -Milliseconds 250
    }
  } -ArgumentList $consent, $p.Id, "$R\streams.txt"
  Start-Sleep -Seconds ($stop + 15)
  Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
  if ($players) { Stop-Process -Id $players.Id -Force -ErrorAction SilentlyContinue }
  if ($zplayer) { Stop-Process -Id $zplayer.Id -Force -ErrorAction SilentlyContinue }
  Start-Sleep -Seconds 2
  Stop-Job $poll -ErrorAction SilentlyContinue; Remove-Job $poll -Force -ErrorAction SilentlyContinue
  Remove-Item Env:CAP_GPUI_MEETING_BACKUP_FAULT -ErrorAction SilentlyContinue
  Get-Content "$R\logs\cap-gpui.log*" -ErrorAction SilentlyContinue | Set-Content "$R\app.log"
  & $py "$Here\bm_analyze.py" $R "$Here\keys.tsv" | Tee-Object -Append "$Work\summary.txt"
}

$needTwo = @('both1', 'both2', 'both3', 'stall', 'recover', 'recover2', 'backup_stall')
Get-Content "$Here\cases.txt" | Where-Object { $_ -and -not $_.StartsWith('#') } | ForEach-Object {
  $name, $arms, $secs, $mic, $backup, $micAudio, $backupAudio, $envs = $_ -split '\|'
  if (-not $arms.Contains($Arm)) { return }
  if ($Only -and -not (" $Only ".Contains(" $name ") -or ($name -eq 'fail_open_z' -and " $Only ".Contains(' fail_open ')))) { return }
  if (-not $two -and $needTwo -contains $name) { "$name SKIPPED: one virtual input only" | Tee-Object -Append "$Work\summary.txt"; return }
  Run-Case $name $secs $mic $backup $micAudio $backupAudio ($envs -split ';')
}
"== summary"; Get-Content "$Work\summary.txt"
Select-String -Path "$Work\*\app.log", "$Work\*\app.err" -Pattern 'BM_STEP|backup microphone|taken from|meeting health line|microphone.s health|panicked' -ErrorAction SilentlyContinue | Select-Object -First 200 | ForEach-Object { $_.Line }
