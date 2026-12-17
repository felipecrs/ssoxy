# Windows runs this from the shared folder at each logon, in the desktop session (see the xtask).
# Test runs put the tests in the shared folder; without them, this is the image build, so it
# installs Chrome (baked into the image), if Google signed it, and powers off.
$share = '\\host.lan\Data'

if (-not (Test-Path "$share\e2e.exe")) {
    # Image build: install Chrome into the image so every later (snapshot) run already has it, then
    # power off. msiexec from a UNC path is flaky, so copy it local first.
    $result = 'provisioned'
    if (Test-Path "$share\chrome.msi") {
        Copy-Item "$share\chrome.msi" C:\chrome.msi
        # No hash pins the MSI, which is whatever Google serves now. Its signature says who published
        # it and that it was not altered since, so it must be valid and Google's, or nothing installs.
        $sig = Get-AuthenticodeSignature C:\chrome.msi
        $signer = $sig.SignerCertificate.Subject
        $result = "Chrome MSI signature: $($sig.Status) ($($sig.StatusMessage)), signed by $signer"
        if ($sig.Status -eq 'Valid' -and $signer -match '(^|, )CN="?Google LLC"?(,|$)') {
            Start-Process msiexec -ArgumentList '/i', 'C:\chrome.msi', '/qn', '/norestart' -Wait
        } else {
            $result = "failed: the Chrome MSI is not validly signed by Google LLC. $result"
        }
        Remove-Item C:\chrome.msi
    }
    # The xtask prints this. Written elsewhere and moved in, so it never reads it half written.
    Set-Content "$share\provisioned.partial" $result
    Move-Item "$share\provisioned.partial" "$share\provisioned"
    Stop-Computer -Force
    exit
}

Set-Content "$share\started" 'started'
# Turn clipboard history (Win+V) on, so the tests check that ssoxy deletes the browser's copies from
# it. On this build (26100) history records nothing while Suggested actions is on, not even a copy
# in Notepad; with it off it records (measured on two fresh boots, ADR 0007, "The clipboard").
reg add HKCU\Software\Microsoft\Clipboard /v EnableClipboardHistory /t REG_DWORD /d 1 /f | Out-Null
reg add HKCU\Software\Microsoft\Windows\CurrentVersion\SmartActionPlatform\SmartClipboard /v Disabled /t REG_DWORD /d 1 /f | Out-Null
# Run local copies: Windows asks before running programs from a network folder.
New-Item -ItemType Directory C:\e2e -Force | Out-Null
Copy-Item "$share\*.exe" C:\e2e\
$env:CI = 'true'
$env:RUST_BACKTRACE = '1'
# The tests launch this; the proxy and the probe client are the same binary.
$env:SSOXY_BIN = 'C:\e2e\ssoxy.exe'
$testArgs = Get-Content "$share\test-args" -TotalCount 1
# The first Chrome start after a boot reads Chrome from a cold disk: its window took 5 to 6.5 s to
# show in probed runs, against under a millisecond past the launch wait for every start after it, and
# over 20 s in failed runs. Pay that once here, bounded and timed, so the tests never see it.
$chrome = 'C:\Program Files\Google\Chrome\Application\chrome.exe'
$took = Measure-Command {
    Start-Process $chrome -ArgumentList '--headless', '--no-first-run', "--user-data-dir=$env:TEMP\chrome-once", '--dump-dom', 'about:blank' -PassThru -WindowStyle Hidden |
        Wait-Process -Timeout 120 -ErrorAction SilentlyContinue
}
"Chrome $((Get-Item $chrome).VersionInfo.ProductVersion), started once in $([int]$took.TotalSeconds) s" | Set-Content "$share\tests.log"
# Microsoft Defender's view of the one binary every method ships in (ADR 0025): a scan now, then,
# after the tests ran it under real-time protection and behaviour monitoring, what Defender found.
try { Update-MpSignature } catch { "Defender signature update failed: $_" | Add-Content "$share\tests.log" }
$defender = Get-MpComputerStatus
"Defender $($defender.AMProductVersion), signatures $($defender.AntivirusSignatureVersion), real-time protection $($defender.RealTimeProtectionEnabled)" | Add-Content "$share\tests.log"
Start-MpScan -ScanType CustomScan -ScanPath C:\e2e\ssoxy.exe
# cmd writes the output straight to a file, so processes the tests start can't hold a pipe open.
cmd /d /c "C:\e2e\e2e.exe $testArgs >> `"$share\tests.log`" 2>&1"
$code = $LASTEXITCODE
$found = @(Get-MpThreatDetection)
"Defender detections: $($found.Count)" | Add-Content "$share\tests.log"
if ($found) {
    $found | Format-List ThreatID, Resources, ProcessName, InitialDetectionTime | Out-String | Add-Content "$share\tests.log"
    if ($code -eq 0) { $code = 1 }
}
# Written elsewhere and moved in, so the xtask never reads it half written.
Set-Content "$share\exit-code.partial" $code
Move-Item "$share\exit-code.partial" "$share\exit-code"
