# stage070.ps1 -Zip <artifact zip> -Side <name> -Layout kit|cli -ExeRel <path of cap.exe inside the unpacked archive>
# Unpacks a CLI artifact into C:\rig\bins\<side> and checks it.
#   kit: the fast-proof kit's artifact (cap-bin.tar.gz + manifest.json; bin\cap.exe with every DLL in bin\)
#   cli: the gate's own build (cli-windows.tgz; bin\cap.exe, commit.txt, SHA256SUMS)
# Verifies every file's sha256 (manifest.json or SHA256SUMS), checks dxcompiler.dll, dxil.dll and the FFmpeg DLLs
# sit beside the exe, prints the commit and the exe hash, and writes C:\rig\dl\stage-<side>.done as its last act.
# Touches only C:\rig\bins\<side> and C:\rig\dl\c-<side>.
param([string]$Zip, [string]$Side, [string]$Layout = "kit", [string]$ExeRel = "bin\cap.exe")
$ErrorActionPreference = "Stop"
$py = "C:\Python312\python.exe"
if (-not (Test-Path $py)) { $py = (Get-Command python).Source }
$tmp = "C:\rig\dl\c-$Side"
$dst = "C:\rig\bins\$Side"
$done = "C:\rig\dl\stage-$Side.done"
Remove-Item -Force $done -ErrorAction SilentlyContinue
$status = "FAIL"
try {
    Remove-Item -Recurse -Force $tmp, $dst -ErrorAction SilentlyContinue
    New-Item -Force -ItemType Directory $tmp, $dst | Out-Null
    Expand-Archive -Force $Zip $tmp
    $tgz = Get-ChildItem $tmp -Recurse -File | Where-Object { $_.Name -like "*.tgz" -or $_.Name -like "*.tar.gz" } | Select-Object -First 1
    if (-not $tgz) { throw "no .tgz or .tar.gz in the artifact zip: $((Get-ChildItem $tmp -Recurse -File | ForEach-Object Name) -join ', ')" }
    tar -xzf $tgz.FullName -C $dst
    if ($LASTEXITCODE -ne 0) { throw "tar exit $LASTEXITCODE" }
    $exe = Join-Path $dst $ExeRel
    if (-not (Test-Path $exe)) { throw "no $ExeRel in the archive; top level: $((Get-ChildItem $dst | ForEach-Object Name) -join ', ')" }
    $manifest = Get-ChildItem $tmp -Recurse -File -Filter manifest.json | Select-Object -First 1
    if ($manifest) {
        Copy-Item $manifest.FullName "$dst\manifest.json" -Force
        & $py -I C:\rig\x\manifestcheck.py "$dst\manifest.json" $dst | Out-File -Encoding ascii "$dst\manifest-check.txt"
        $check = Get-Content "$dst\manifest-check.txt" -Tail 1
        $commit = (Get-Content "$dst\manifest.json" -Raw | ConvertFrom-Json).sha
        Set-Content -Encoding ascii "$dst\commit.txt" $commit
    } elseif (Test-Path "$dst\SHA256SUMS") {
        & $py -I C:\rig\x\manifestcheck.py "$dst\SHA256SUMS" $dst | Out-File -Encoding ascii "$dst\sums-check.txt"
        $check = Get-Content "$dst\sums-check.txt" -Tail 1
        $commit = (Get-Content "$dst\commit.txt" -Raw).Trim()
    } else {
        $check = "MANIFEST FAIL no manifest.json and no SHA256SUMS in the artifact"
        $commit = if (Test-Path "$dst\commit.txt") { (Get-Content "$dst\commit.txt" -Raw).Trim() } else { "unknown" }
    }
    $folder = Split-Path $exe
    $dxc = Test-Path (Join-Path $folder "dxcompiler.dll")
    $dxil = Test-Path (Join-Path $folder "dxil.dll")
    $ff = @(Get-ChildItem $folder -Filter "avcodec-*.dll").Count
    "$Side layout $Layout commit $commit exe $ExeRel sha256 $((Get-FileHash $exe).Hash.Substring(0,16))"
    "$Side hashes: $check"
    "$Side beside the exe: dxcompiler.dll $dxc, dxil.dll $dxil, FFmpeg avcodec DLLs $ff, files $(@(Get-ChildItem $folder -File).Count)"
    if ($check -like "MANIFEST OK*" -and $dxc -and $dxil -and $ff -ge 1) { $status = "OK" }
} catch {
    "$Side STAGE ERROR: $($_.Exception.Message)"
}
"$Side STAGE $status"
Set-Content -Encoding ascii $done $status
