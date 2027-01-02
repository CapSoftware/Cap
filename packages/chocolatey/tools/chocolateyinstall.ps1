$ErrorActionPreference = 'Stop'

if (-not [Environment]::Is64BitOperatingSystem) {
    throw 'Cap requires a 64-bit version of Windows.'
}

$packageArgs = @{
    packageName = $env:ChocolateyPackageName
    fileType = 'exe'
    url = 'https://cdn.crabnebula.app/asset/01M9R1RMG862NX0XWE7WR9399X'
    checksum = '77f0b5de95efb23d38b27453eb356172469c601aad5d7fa7b9e05cf94813b818'
    checksumType = 'sha256'
    silentArgs = '/S'
    validExitCodes = @(0)
}

Install-ChocolateyPackage @packageArgs
