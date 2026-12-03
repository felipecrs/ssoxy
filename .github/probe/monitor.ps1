# PROBE (temporary): every 2 seconds, the main browser processes and anything that updates or scans them.
$log = Join-Path $env:SSOXY_PROBE_DIR 'ps.log'
while ($true) {
  "=== $((Get-Date).ToUniversalTime().ToString('HH:mm:ss'))" | Add-Content $log
  Get-CimInstance Win32_Process |
    Where-Object { ($_.Name -eq 'chrome.exe' -and "$($_.CommandLine)" -notmatch '--type=') -or $_.Name -match 'updater|elevation|GoogleUpdate|MsMpEng|ssoxy' } |
    ForEach-Object { '{0} {1} {2} {3}' -f $_.ProcessId, $_.ParentProcessId, $_.CreationDate.ToString('HH:mm:ss'), "$($_.CommandLine)".Substring(0, [Math]::Min(250, "$($_.CommandLine)".Length)) } |
    Add-Content $log
  # Busiest processes by CPU and by disk writes over the last sample.
  $perf = Get-CimInstance Win32_PerfFormattedData_PerfProc_Process | Where-Object { $_.Name -notin '_Total', 'Idle' }
  'cpu% ' + (($perf | Sort-Object PercentProcessorTime -Descending | Select-Object -First 8 | ForEach-Object { '{0}={1}' -f $_.Name, $_.PercentProcessorTime }) -join ' ') | Add-Content $log
  'wKB/s ' + (($perf | Sort-Object IOWriteBytesPersec -Descending | Select-Object -First 8 | ForEach-Object { '{0}={1}' -f $_.Name, [int]($_.IOWriteBytesPersec / 1KB) }) -join ' ') | Add-Content $log
  Start-Sleep -Seconds 1
}
