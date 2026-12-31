# ADR 0109: Pace a site over every process, and rest it after a check

Status: accepted (2026-12-31, the owner's issue
[#485](https://github.com/felipecrs/ssoxy/issues/485)). Amends
[ADR 0038](0038-one-output-contract.md): the call that meets a check still looks for no other way,
but a later search that names no engine may start at another one.

## Context

Google sometimes asks the owner to prove they are not a bot when ssoxy searches, and not when they
search by hand. The agent learned nothing of it: once the user had answered, the call gave normal
results. ssoxy spaced the loads of a host 1.5 s apart, in memory
(`Browser::paced`, `crates/webtools/src/browser.rs`), so each `ssoxy mcp` process paced on its own,
and 37 of them were running when this was seen. Which of the pace, the address opened or the number
of processes brings the check is not known. Google documents no threshold.

## Decision

- **A site file may set `pace`**, in seconds: one load at a time, that far apart, over every ssoxy
  process of the user, for the pages of its `session` hosts under its `session_paths`. Google's
  search sets 10, **a judgment**. It covers Google Shopping (`/search`), not Flights or Hotels,
  where one stay search opens several pages.
- **The processes share a folder**, `pace` in ssoxy's data folder. A file per host is locked while
  one of its pages loads, and its modification time is when the last load ended. The data folder is
  the one thing every process has: the extension's native host sees only the extension method, and
  an older host keeps running until the browser restarts. When the file can't be used, the page
  loads at the process's own pace.
- **A load takes its tab and its turn only when both are free.** A process out of tabs holds up no
  other, and a load waiting for its turn takes no tab. Both stay taken until the read ends, also one
  ssoxy stopped waiting for, whose tab still loads. A look at a site the extension refuses adds no
  gap, unless the page was then asked for with no session.
- **A time more than a minute ahead of the clock counts for nothing**: a clock set back would
  otherwise stretch a rest, and every wait, by as much.
- **A check that reaches the user is said**: a `check` line in the log, and, once they pass it, a
  `warnings` line (one they don't pass is the call's `needs_user` error). It is one a person has to
  answer: a check that passes by itself (a proof of work) does not count, and neither does one met
  with nobody to ask. An action's item that has clicked is not left to pass one by itself (amended
  2026-12-31), since going on could click again: it goes on only after the user's answer in the MCP
  host, and where the host can't ask it stays `needs_user`. Either way the check counts.
- **The host then rests for 30 minutes** (a judgment too), noted as `<host>.check` in the same
  folder. A `search` that names no engine leaves that engine out, says so in `skipped` as
  `rate_limited` with `retry_after_s`, and uses the next default one, also when the check came
  while the search waited for its turn. A named engine is searched, with a warning to prefer
  another. An engine is not left out when no other is there, or when it holds a tab left open for
  the user (ADR 0091), which calling again takes up.

The rule is generic: no code names Google, and it holds for any search engine whose check reaches
the user. Stores, stays and flights are not left out: there, a source left out is a price the user
doesn't get to compare.

## Why a search with no engine moves on

ADR 0038 says ssoxy never goes to another engine by itself. That is about the call a site turned
away: going elsewhere would hide the check from the user. Here the user has been asked, the call
that met the check ends as before, and only another call that names no engine, a later one or one
still waiting for its turn, starts at another.
Telling the agent alone would not reach the other processes: each would send Google one more search
before it heard, with the user's browser the one that pays.

## Not done

- The native host or the extension as the queue: a release through the stores for what a lock file
  does.
- A queue in order of arrival: whoever looks first after a release goes next. A call far back ends
  as `timed_out`, which already says to call again with fewer loads at once.
- A different way of opening Google (typing into its search box): nothing shows it matters.
