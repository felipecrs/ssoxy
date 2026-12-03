#!/usr/bin/env bash
# PROBE (temporary): process list and stacks of a browser that stopped answering, before it is killed.
pid=$1 why=$2
out="$SSOXY_PROBE_DIR/diag-$(date +%s)-$pid"
{
  echo "why=$why pid=$pid at $(date -u +%FT%T)"
  ps -axo pid,ppid,lstart,etime,stat,%cpu,rss,command | grep -iE "PID|chrom|google|ssoxy|securityd|trustd|syspolicy|updater|mds" | grep -v grep | cut -c1-400
  if [ "$(uname)" = Darwin ]; then top -l 1 -n 15 -o cpu -stats pid,command,cpu,state; else top -b -n 1 | head -30; fi
} > "$out.ps.txt" 2>&1
if [ "$(uname)" = Darwin ]; then
  sample "$pid" 3 -file "$out.sample.txt" > /dev/null 2>&1
  for c in $(pgrep -P "$pid"); do sample "$c" 1 -file "$out.child-$c.sample.txt" > /dev/null 2>&1; done
else
  sudo gdb -p "$pid" -batch -ex "thread apply all bt 20" > "$out.gdb.txt" 2>&1 || true
fi
