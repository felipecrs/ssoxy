# PROBE (temporary): every 2 seconds, the main browser processes and anything that updates or scans them.
$log = Join-Path $env:SSOXY_PROBE_DIR 'ps.log'
while ($true) {
  "=== $((Get-Date).ToUniversalTime().ToString('HH:mm:ss'))" | Add-Content $log
  Get-CimInstance Win32_Process |
    Where-Object { ($_.Name -eq 'chrome.exe' -and "$($_.CommandLine)" -notmatch '--type=') -or $_.Name -match 'updater|elevation|GoogleUpdate|MsMpEng|ssoxy' } |
    ForEach-Object { '{0} {1} {2} {3}' -f $_.ProcessId, $_.ParentProcessId, $_.CreationDate.ToString('HH:mm:ss'), "$($_.CommandLine)".Substring(0, [Math]::Min(250, "$($_.CommandLine)".Length)) } |
    Add-Content $log
  Start-Sleep -Seconds 2
}
