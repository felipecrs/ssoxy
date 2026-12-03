#!/usr/bin/env bash
# PROBE (temporary): every second, the main browser processes and anything that updates or scans them.
while true; do
  echo "=== $(date -u +%T) $(defaults read "/Applications/Google Chrome.app/Contents/Info.plist" CFBundleShortVersionString 2>/dev/null) $(ls "/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Framework.framework/Versions" 2>/dev/null | tr "\n" " ")"
  ps -axo pid,ppid,etime,stat,%cpu,rss,command | grep -E "Google Chrome( |$)|/chrome( |$)|GoogleUpdater|ksadmin|keystone|softwareupdate|XProtect|syspolicyd|mds_stores|ssoxy-" | grep -vE "grep|Helper|--type=" | cut -c1-300
  sleep 1
done
