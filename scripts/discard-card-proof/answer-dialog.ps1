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
$buttons = $dialog.FindAll($scope::Descendants, $buttonType)
$names = @($buttons | ForEach-Object { $_.Current.Name })
Write-Output ("dialog '" + $dialog.Current.Name + "' buttons: " + ($names -join ", "))
Start-Sleep -Seconds 6
if ($null -eq (Get-Process cap-gpui -ErrorAction SilentlyContinue)) {
	Write-Output "the app exited while the dialog was open"
	exit 1
}
foreach ($button in $buttons) {
	if ($wanted -contains $button.Current.Name) {
		$button.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
		Write-Output ("pressed " + $button.Current.Name)
		exit 0
	}
}
Write-Output "no matching button"
exit 1
