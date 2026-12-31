# The PowerShell twin of cap-profile.sh. Dot-source this file, then call
# `Set-CapProfileServerUrl <profile dir> [server url]` right before starting
# Cap. It writes general_settings.serverUrl into <profile dir>\store (the file
# Cap reads; other keys are kept) and exits 1 when the store still has none.
#
# The URL is the argument when given, else CAP_HARNESS_SERVER_URL, else
# http://127.0.0.1:9, a port nothing listens on.
$CapProfileDefaultServerUrl = 'http://127.0.0.1:9'

function Write-CapProfileServerUrl([string]$Dir, [string]$Url) {
  if (-not $Url) { $Url = $env:CAP_HARNESS_SERVER_URL }
  if (-not $Url) { $Url = $CapProfileDefaultServerUrl }
  New-Item -ItemType Directory -Force $Dir | Out-Null
  $store = Join-Path $Dir 'store'
  $text = if (Test-Path $store) { [IO.File]::ReadAllText($store) } else { '' }
  $json = if ($text.Trim()) { $text | ConvertFrom-Json } else { [pscustomobject]@{} }
  if ($json -isnot [System.Management.Automation.PSCustomObject]) { return }
  if ($null -eq $json.general_settings) {
    $json | Add-Member -NotePropertyName general_settings -NotePropertyValue ([pscustomobject]@{})
  }
  if ($json.general_settings -isnot [System.Management.Automation.PSCustomObject]) { return }
  if ($json.general_settings.serverUrl -ne $Url) {
    $json.general_settings | Add-Member -NotePropertyName serverUrl -NotePropertyValue $Url -Force
    [IO.File]::WriteAllText($store, ($json | ConvertTo-Json -Depth 64 -Compress), [Text.UTF8Encoding]::new($false))
  }
}

function Assert-CapProfileServerUrl([string]$Dir) {
  $store = Join-Path $Dir 'store'
  $url = $null
  try { $url = ([IO.File]::ReadAllText($store) | ConvertFrom-Json).general_settings.serverUrl } catch { }
  if (-not ($url -is [string]) -or -not $url.Trim()) {
    [Console]::Error.WriteLine("cap-profile: refusing to launch Cap: $store has no general_settings.serverUrl")
    exit 1
  }
  Write-Host "cap-profile: serverUrl=$url in $store"
}

function Set-CapProfileServerUrl([string]$Dir, [string]$Url) {
  Write-CapProfileServerUrl $Dir $Url
  Assert-CapProfileServerUrl $Dir
}
