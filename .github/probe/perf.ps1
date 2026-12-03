# PROBE (temporary): disk latency and queue, CPU and run queue, once a second.
$counters = @(
  '\PhysicalDisk(*)\Avg. Disk sec/Write',
  '\PhysicalDisk(*)\Avg. Disk sec/Read',
  '\PhysicalDisk(*)\Current Disk Queue Length',
  '\PhysicalDisk(*)\Disk Writes/sec',
  '\Processor(_Total)\% Processor Time',
  '\System\Processor Queue Length'
)
& typeperf @counters -si 1 -f CSV -y -o (Join-Path $env:SSOXY_PROBE_DIR 'perf.csv')
