# set_room.ps1 (Windows PowerShell): cable 3's "Speakers" becomes the default output (what the
# app records as computer audio, the room), so the speech played into cables 1 and 2 (the two
# microphones) is not also the call's audio. Cable 1's "CABLE Output" becomes the default input.
$ErrorActionPreference = 'Continue'
$ProgressPreference = 'SilentlyContinue'
Install-PackageProvider -Name NuGet -MinimumVersion 2.8.5.201 -Force -Scope CurrentUser | Out-Null
Install-Module -Name AudioDeviceCmdlets -Force -Scope CurrentUser -AllowClobber
Import-Module AudioDeviceCmdlets
$all = Get-AudioDevice -List
$room = $all | Where-Object { $_.Type -eq 'Playback' -and $_.Name -eq 'Speakers (3- VB-Audio Virtual Cable)' } | Select-Object -First 1
$mic = $all | Where-Object { $_.Type -eq 'Recording' -and $_.Name -eq 'CABLE Output (VB-Audio Virtual Cable)' } | Select-Object -First 1
if ($room) { Set-AudioDevice -ID $room.ID | Out-Null } else { 'no third cable: default output left as is' }
if ($mic) { Set-AudioDevice -ID $mic.ID | Out-Null }
Get-AudioDevice -List | Format-Table Index, Default, Type, Name -AutoSize | Out-String -Width 200
