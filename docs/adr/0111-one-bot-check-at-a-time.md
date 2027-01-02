# ADR 0111: One bot check of a host waits for the user at a time

Status: accepted (2027-01-01). Amends [ADR 0109](0109-pace-a-site-and-rest-it-after-a-check.md).

## Context

The owner found several Google pages asking them to prove they are not a robot. Their log had four
`check` lines for `www.google.com` in two minutes (23:15:58 to 23:18:01 UTC), right after two
agent sessions started price searches at once. ssoxy paced those loads, but each call that met a
check kept its own tab and asked for it, while one was already waiting. A named engine and a store
are searched even while the host rests, so ADR 0109 did not stop them.

## Decision

- While a check waits for the user, ssoxy holds a lock on `<host>.ask` in the `pace` folder. A paced
  load of that host, in this or any other process, waits behind it and takes no tab. A search that
  names no engine goes to another at once, as before.
- When the user answers, the lock goes and the loads that waited go on, at the host's pace.
- When they give no answer, the file says so, and the loads that waited end as `needs_user`
  (`captcha`) without opening a tab. So does one whose own call must answer first. A later call
  loads as before, and may ask again.
- Only paced hosts (ADR 0109), which today is Google's search pages: elsewhere a check of one page
  says little about another, and nothing was reported.

## Not done

- Keeping the host shut until the user answers a tab that a call left open: no process but the one
  that left it can tell whether they did.
- Avoiding the check. Which of the pace, the address or the number of processes brings it is still
  not known, and ssoxy answers no check (ADR 0038).
