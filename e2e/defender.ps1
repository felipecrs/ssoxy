# What Microsoft Defender makes of ssoxy-cookies with and without App-Bound support: each file as it
# lands on disk and in an on-demand scan, then each build reading a real App-Bound (v20) cookie.
# logon.ps1 runs this inside the disposable e2e VM instead of the tests when the xtask stages it
# (SSOXY_E2E_DEFENDER). A measurement: it reports, and fails only if it cannot run. Never run it on a
# machine you care about.
$ErrorActionPreference = 'Continue'
$default = 'C:\e2e\ssoxy-cookies.exe'
$appBound = 'C:\e2e\ssoxy-cookies-app-bound.exe'
$mpCmdRun = "$env:ProgramFiles\Windows Defender\MpCmdRun.exe"
$chrome = "$env:ProgramFiles\Google\Chrome\Application\chrome.exe"
$port = 18720
$start = Get-Date

function Write-Section($title) { "`n== $title" }

Write-Section 'Defender'
# Cloud verdicts stay on, as on a managed machine, but no sample of ssoxy leaves the VM.
Set-MpPreference -SubmitSamplesConsent NeverSend
# The image's signatures are as old as its ISO.
$update = Start-Process $mpCmdRun '-SignatureUpdate' -NoNewWindow -PassThru
if (-not $update.WaitForExit(480000)) { 'The signature update was still running after 8 minutes.' }
Get-MpComputerStatus | Format-List AMProductVersion, AMEngineVersion, AntivirusSignatureVersion,
    AntivirusSignatureLastUpdated, RealTimeProtectionEnabled, BehaviorMonitorEnabled, IsTamperProtected
Get-MpPreference | Format-List MAPSReporting, SubmitSamplesConsent, CloudBlockLevel, PUAProtection

Write-Section 'Each file after logon.ps1 copied it (real-time protection scans it as it lands)'
foreach ($exe in $default, $appBound) { '{0} on disk: {1}' -f $exe, (Test-Path $exe) }

Write-Section 'An on-demand scan of each file'
foreach ($exe in $default, $appBound) {
    if (-not (Test-Path $exe)) { continue }
    & $mpCmdRun -Scan -ScanType 3 -File $exe -DisableRemediation
    'Exit code {0} for {1} (0: no threat, 2: threat found)' -f $LASTEXITCODE, $exe
}

Write-Section 'A v20 cookie in the Default profile of the installed Chrome'
$server = Start-Job {
    param($port)
    $listener = [System.Net.HttpListener]::new()
    $listener.Prefixes.Add("http://127.0.0.1:$port/")
    $listener.Start()
    while ($true) {
        $context = $listener.GetContext()
        $context.Response.AppendHeader('Set-Cookie', 'ssoxy_defender=1; Max-Age=86400; Path=/')
        $body = [Text.Encoding]::UTF8.GetBytes('<title>ssoxy</title>')
        $context.Response.OutputStream.Write($body, 0, $body.Length)
        $context.Response.Close()
    }
} -ArgumentList $port
Start-Sleep 5
Start-Process $chrome '--no-first-run', '--no-default-browser-check', "http://127.0.0.1:$port/"
Start-Sleep 20
# Closing the window, not killing the process, so Chrome writes the cookie to disk.
Get-Process chrome -ErrorAction SilentlyContinue | Where-Object MainWindowHandle -ne 0 |
    ForEach-Object { $null = $_.CloseMainWindow() }
Wait-Process chrome -Timeout 60 -ErrorAction SilentlyContinue
Get-Process chrome -ErrorAction SilentlyContinue | Stop-Process -Force
Stop-Job $server
Remove-Job $server -Force

# The default build must fail on the v20 cookie (which shows it is one); the App-Bound build must
# read it.
$env:SSOXY_NOTIFY = 'never'
$env:SSOXY_ASK = 'never'
foreach ($exe in $default, $appBound) {
    Write-Section "Reading it with $(Split-Path -Leaf $exe)"
    if (-not (Test-Path $exe)) { 'The file is gone.'; continue }
    cmd /d /c "$exe cookies http://127.0.0.1:$port/ --browser chrome 2>&1"
    "Exit code $LASTEXITCODE"
}

Write-Section 'What Defender reported since this script started (after 2 minutes for late verdicts)'
Start-Sleep 120
Get-MpThreatDetection | Where-Object InitialDetectionTime -ge $start | Format-List *
# 1006-1008 and 1116-1119: malware found and acted on; 1015: suspicious behavior; 1121-1122: attack
# surface reduction (https://learn.microsoft.com/en-us/defender-endpoint/troubleshoot-microsoft-defender-antivirus).
Get-WinEvent -FilterHashtable @{ LogName = 'Microsoft-Windows-Windows Defender/Operational'; StartTime = $start } -ErrorAction SilentlyContinue |
    Where-Object Id -In 1006, 1007, 1008, 1015, 1116, 1117, 1118, 1119, 1121, 1122 |
    Format-List TimeCreated, Id, Message
foreach ($exe in $default, $appBound) { '{0} still on disk: {1}' -f $exe, (Test-Path $exe) }
exit 0
