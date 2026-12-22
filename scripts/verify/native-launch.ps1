# Starts a test binary from PowerShell. Git Bash starts its child processes
# with Windows crash reporting off (SEM_NOGPFAULTERRORBOX), so a test that
# crashes under run.sh leaves no dump; PowerShell clears that mode.
$exe = $args[0]
$rest = @()
if ($args.Count -gt 1) { $rest = $args[1..($args.Count - 1)] }
$process = Start-Process -FilePath $exe -ArgumentList $rest -NoNewWindow -Wait -PassThru
# retry.py matches a crash dump (<exe>.<pid>.dmp) to its test through this.
if ($process.ExitCode -ne 0 -and $env:CAP_VERIFY_REPORT_DIR) {
    New-Item -ItemType Directory -Force $env:CAP_VERIFY_REPORT_DIR | Out-Null
    @{
        pid  = $process.Id
        exe  = [System.IO.Path]::GetFileNameWithoutExtension($exe)
        args = @($rest)
        exit = $process.ExitCode
    } | ConvertTo-Json -Compress | Out-File -Encoding utf8 (Join-Path $env:CAP_VERIFY_REPORT_DIR "launch-$($process.Id).json")
}
exit $process.ExitCode
