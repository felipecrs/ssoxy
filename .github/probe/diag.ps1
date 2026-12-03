# PROBE (temporary): process list and stacks of a browser that stopped answering, before it is killed.
param($procId, $why)
$out = Join-Path $env:SSOXY_PROBE_DIR ("diag-{0}-{1}" -f [DateTimeOffset]::UtcNow.ToUnixTimeSeconds(), $procId)
"why=$why pid=$procId at $(Get-Date -Format o)" | Out-File "$out.ps.txt"
$procs = Get-CimInstance Win32_Process
$procs | Where-Object { $_.Name -match 'chrome|elevation|ssoxy|devtools|browser|updater|MsMpEng|probe|svchost' -and $_.Name -notmatch '^svchost' -or $_.ProcessId -eq $procId } |
  Select-Object ProcessId, ParentProcessId, CreationDate, Name, @{n = 'Cmd'; e = { "$($_.CommandLine)".Substring(0, [Math]::Min(300, "$($_.CommandLine)".Length)) } } |
  Format-Table -AutoSize -Wrap | Out-String -Width 600 | Add-Content "$out.ps.txt"
Get-Process | Sort-Object CPU -Descending | Select-Object -First 15 Name, Id, CPU, WS | Format-Table | Out-String | Add-Content "$out.ps.txt"
Get-Service *Google*, *gupdate* -ErrorAction SilentlyContinue | Format-Table | Out-String | Add-Content "$out.ps.txt"
# Stacks from the Windows SDK's cdb, attached without stopping the process, with Microsoft's symbols only.
$cdb = 'C:\Program Files (x86)\Windows Kits\10\Debuggers\x64\cdb.exe'
if (Test-Path $cdb) {
  $kids = $procs | Where-Object { $_.ParentProcessId -eq [int]$procId } | ForEach-Object ProcessId
  foreach ($p in @([int]$procId) + $kids) {
    & $cdb -pv -p $p -y "srv*$env:RUNNER_TEMP\sym*https://msdl.microsoft.com/download/symbols" -c '~*kc 25;q' *> "$out.cdb-$p.txt"
  }
} else { 'no cdb' | Add-Content "$out.ps.txt" }
