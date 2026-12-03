#!/usr/bin/env bash
# PROBE (temporary): the installed Chrome, its updater and their logs.
case "$RUNNER_OS" in
  macOS)
    app="/Applications/Google Chrome.app"
    "$app/Contents/MacOS/Google Chrome" --version
    ls "$app/Contents/Frameworks/Google Chrome Framework.framework/Versions"
    defaults read "$app/Contents/Info.plist" KSVersion 2>/dev/null
    launchctl list | grep -i google
    sudo launchctl list | grep -i google
    ls -la ~/Library/Application\ Support/Google/ /Library/Application\ Support/Google/ 2>&1
    for f in ~/Library/Application\ Support/Google/GoogleUpdater/updater.log /Library/Application\ Support/Google/GoogleUpdater/updater.log; do
      echo "--- $f"; sudo tail -n 80 "$f" 2>&1
    done
    # The whole log, for when the updater installed Chrome.
    [ -n "$SSOXY_PROBE_DIR" ] && cp ~/Library/Application\ Support/Google/GoogleUpdater/updater.log "$SSOXY_PROBE_DIR/updater-$(date +%s).log" 2>/dev/null
    security list-keychains; security show-keychain-info ~/Library/Keychains/login.keychain-db 2>&1
    security find-generic-password -s "Chrome Safe Storage" 2>&1 | head -5
    ;;
  Windows)
    pwsh -NoProfile -Command '
      (Get-Item "C:/Program Files/Google/Chrome/Application/chrome.exe").VersionInfo.ProductVersion
      Get-ChildItem "C:/Program Files/Google/Chrome/Application" -Directory | Select-Object -ExpandProperty Name
      Get-Service *Google*, *gupdate* -ErrorAction SilentlyContinue | Format-Table -AutoSize
      Get-ScheduledTask | Where-Object TaskName -match "Google" | Format-Table TaskName, State -AutoSize
      Get-MpComputerStatus | Select-Object RealTimeProtectionEnabled, AntivirusEnabled
      Test-Path "C:/Program Files (x86)/Windows Kits/10/Debuggers/x64/cdb.exe"
      Get-PhysicalDisk | Format-Table DeviceId, FriendlyName, MediaType, BusType, Size -AutoSize
      Get-Partition | Where-Object DriveLetter | Format-Table DiskNumber, DriveLetter, Size -AutoSize
      [System.IO.Path]::GetTempPath()
      Get-ChildItem "$env:ProgramData/Google/GoogleUpdater", "$env:LOCALAPPDATA/Google/GoogleUpdater" -ErrorAction SilentlyContinue | Format-Table -AutoSize
      foreach ($f in "$env:ProgramData/Google/GoogleUpdater/updater.log", "$env:LOCALAPPDATA/Google/GoogleUpdater/updater.log") { "--- $f"; Get-Content $f -Tail 60 -ErrorAction SilentlyContinue }
      Get-WinEvent -FilterHashtable @{LogName="System"; ProviderName="Service Control Manager"; StartTime=(Get-Date).AddMinutes(-40)} -ErrorAction SilentlyContinue | Where-Object Message -match "Google|elevation" | Format-Table TimeCreated, Message -AutoSize -Wrap | Out-String -Width 300'
    ;;
  Linux)
    google-chrome --version
    ls /opt/google/chrome | head -50
    ;;
esac
