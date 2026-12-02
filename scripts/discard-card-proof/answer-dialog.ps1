param([Parameter(Mandatory = $true)][string]$Answer)

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes

$automation = [System.Windows.Automation.AutomationElement]
$scope = [System.Windows.Automation.TreeScope]
$buttonType = New-Object System.Windows.Automation.PropertyCondition(
	$automation::ControlTypeProperty, [System.Windows.Automation.ControlType]::Button)
$wanted = if ($Answer -eq "yes") { @("Yes", "OK") } else { @("No", "Cancel") }

function Find-Dialog {
	$ids = @(Get-Process cap-gpui -ErrorAction SilentlyContinue | ForEach-Object { $_.Id })
	foreach ($id in $ids) {
		$owned = New-Object System.Windows.Automation.PropertyCondition($automation::ProcessIdProperty, $id)
		foreach ($window in $automation::RootElement.FindAll($scope::Children, $owned)) {
			$candidates = @($window) + @($window.FindAll($scope::Children, [System.Windows.Automation.Condition]::TrueCondition))
			foreach ($candidate in $candidates) {
				if ($candidate.Current.ClassName -ne "#32770") { continue }
				return $candidate
			}
		}
	}
	return $null
}

$deadline = (Get-Date).AddSeconds(60)
$dialog = $null
while ((Get-Date) -lt $deadline -and $null -eq $dialog) {
	$dialog = Find-Dialog
	if ($null -eq $dialog) { Start-Sleep -Milliseconds 300 }
}
if ($null -eq $dialog) {
	Write-Output "no dialog"
	exit 1
}
$all = [System.Windows.Automation.Condition]::TrueCondition
$target = $null
$waited = 0
while ($null -eq $target -and $waited -lt 40) {
	foreach ($element in $dialog.FindAll($scope::Descendants, $all)) {
		if ($wanted -contains $element.Current.Name) { $target = $element; break }
	}
	if ($null -eq $target) { Start-Sleep -Milliseconds 250; $waited++ }
}
foreach ($element in $dialog.FindAll($scope::Descendants, $all)) {
	Write-Output ("  " + $element.Current.ControlType.ProgrammaticName + " '" + $element.Current.Name + "' class " + $element.Current.ClassName)
}
Write-Output ("dialog '" + $dialog.Current.Name + "' class " + $dialog.Current.ClassName)
Start-Sleep -Seconds 6
if ($null -eq (Get-Process cap-gpui -ErrorAction SilentlyContinue)) {
	Write-Output "the app exited while the dialog was open"
	exit 1
}
if ($null -ne $target) {
	$pattern = $null
	if ($target.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)) {
		$pattern.Invoke()
		Write-Output ("pressed " + $target.Current.Name + " (UI Automation invoke)")
		exit 0
	}
}
if ($null -ne $target -and $target.Current.NativeWindowHandle -ne 0) {
	Add-Type -Namespace CardProof -Name Native -MemberDefinition '[DllImport("user32.dll")] public static extern bool PostMessage(System.IntPtr window, uint message, System.IntPtr w, System.IntPtr l);'
	$handle = [System.IntPtr]$target.Current.NativeWindowHandle
	[CardProof.Native]::PostMessage($handle, 0x00F5, [System.IntPtr]::Zero, [System.IntPtr]::Zero) | Out-Null
	Write-Output ("pressed " + $target.Current.Name + " (BM_CLICK to the button)")
	exit 0
}
Write-Output "no button to press"
exit 1
