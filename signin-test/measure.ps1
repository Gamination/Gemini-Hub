# Private RAM of the test window (with its WebView2 processes) and of Firefox.
$all = Get-CimInstance Win32_Process
$mem = @{}
Get-CimInstance Win32_PerfRawData_PerfProc_Process | ForEach-Object { $mem[[int]$_.IDProcess] = $_.WorkingSetPrivate }

function Get-Tree($id) {
    $id
    $all | Where-Object { $_.ParentProcessId -eq $id -and $_.ProcessId -ne $id } | ForEach-Object { Get-Tree $_.ProcessId }
}
function Show-Total($label, $ids) {
    $sum = ($ids | Sort-Object -Unique | ForEach-Object { $mem[[int]$_] } | Measure-Object -Sum).Sum
    "{0}: {1:N0} MB in {2} processes" -f $label, ($sum / 1MB), @($ids | Sort-Object -Unique).Count
}

$test = $all | Where-Object Name -eq "signin-test.exe"
Show-Total "Test window" @($test | ForEach-Object { Get-Tree $_.ProcessId })
Show-Total "Firefox (all tabs)" @($all | Where-Object Name -eq "firefox.exe" | ForEach-Object ProcessId)
