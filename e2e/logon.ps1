# Windows runs this from the shared folder at each logon, in the desktop session (see the xtask).
# Test runs put the tests in the shared folder; without them, this is the image build, so it
# installs Chrome (baked into the image) and powers off.
$share = '\\host.lan\Data'

if (-not (Test-Path "$share\e2e.exe")) {
    # Image build: install Chrome into the image so every later (snapshot) run already has it, then
    # power off. msiexec from a UNC path is flaky, so copy it local first.
    if (Test-Path "$share\chrome.msi") {
        Copy-Item "$share\chrome.msi" C:\chrome.msi
        Start-Process msiexec -ArgumentList '/i', 'C:\chrome.msi', '/qn', '/norestart' -Wait
        Remove-Item C:\chrome.msi
    }
    Set-Content "$share\provisioned" 'provisioned'
    Stop-Computer -Force
    exit
}

Set-Content "$share\started" 'started'
# Run local copies: Windows asks before running programs from a network folder.
New-Item -ItemType Directory C:\e2e -Force | Out-Null
Copy-Item "$share\*.exe" C:\e2e\
$env:CI = 'true'
$env:SSOXY_NOTIFY = 'always' # TEMPORARY (notify branch): show the toasts in the VM
$env:RUST_BACKTRACE = '1'
# The tests launch this; the proxy and the probe client are the same binary.
$env:SSOXY_UI_BIN = 'C:\e2e\ssoxy-ui.exe'
$env:SSOXY_CAPTURE_BIN = 'C:\e2e\ssoxy-capture.exe'
$testArgs = Get-Content "$share\test-args" -TotalCount 1
# cmd writes the output straight to a file, so processes the tests start can't hold a pipe open.
cmd /d /c "C:\e2e\e2e.exe $testArgs > `"$share\tests.log`" 2>&1"
# Written elsewhere and moved in, so the xtask never reads it half written.
Set-Content "$share\exit-code.partial" $LASTEXITCODE
Move-Item "$share\exit-code.partial" "$share\exit-code"
