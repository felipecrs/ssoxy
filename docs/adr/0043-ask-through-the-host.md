# ADR 0043: Ask through the MCP host, wait, and go on with the same call

Status: accepted (2026-12-10). Comes from [#164](https://github.com/felipecrs/ssoxy/issues/164)
(ask the user through the MCP host and wait, instead of failing, when a site needs them) and
[#139](https://github.com/felipecrs/ssoxy/issues/139) (let extension runs wait for the user, and
end a run whose open answer was lost). Builds on [ADR 0036](0036-extension-protocol-v2.md)
(protocol 2, error codes), [ADR 0038](0038-one-output-contract.md) (a check is the user's) and
[ADR 0040](0040-one-allow-list.md) (`allow`). Part of the v0.11.0 batch.

Narrowed (2026-12-31) by [ADR 0108](0108-a-task-asks-nothing.md): a call that may turn into a task
asks the host nothing.

Amended (2026-12-11): an MCP server also starts when the extension can't be used for a reason the
user puts right (the browser isn't running, ssoxy isn't set up in it, several browsers, a policy, a
version, no answer), where it exited before, and each reason has words of its own. See "The
extension can't be used" below.

## Context

When a call needs the user (a check in a page, a site the extension isn't allowed on, a run's tab
stopped at a sign-in), what ssoxy did depended on where it happened. Read from the code at
`3fc170dc`:

| Where | What happened |
|---|---|
| `ssoxy web mcp`, a page with a captcha, sign-in or consent | Already right: the tab is kept, brought to the front, the host is asked (form elicitation), the tool call waits up to five minutes and goes on (`wait_for_user`). |
| `ssoxy web mcp`, a site the extension isn't allowed on | `site_not_allowed` at once, the agent told to ask the user and call again. No wait. |
| `ssoxy web mcp` actions, a run's tab stopped at a check | `Acts::hold` was `None` for an extension tab: the item stopped at `needs_user`, and the agent ran the action again. The act protocol had no op to free the tab for the user or to bring it forward. |
| `ssoxy run --mcp`, `ssoxy mcp`, the extension isn't allowed on the site | (Before this ADR.) The first cookie read failed and ssoxy exited, so the MCP host showed the server as failed, and the user had to restart it after clicking Allow. Only `NoCookies` started signed out. |
| `ssoxy mcp`, signed out | Already right: a URL elicitation to ssoxy's sign-in page, and the call goes on (`bridge/sign_in.rs`). |
| An extension run whose `open` answer is lost | The native host gives up on `open` after 45 s, but the extension may have opened the run. ssoxy never learned its id (the extension chose it: the first tab's id), so the run, its tab and its `declarativeNetRequest` rules lasted until the idle timeout (6 minutes). |

## Decision

### One rule

When a call reaches a state only the user can end, and somebody can be asked, ssoxy asks, waits,
and goes on with the same call. When nobody can be asked, it stops at once with the failure that
says what to do, and never tries another way. The one exception is the `ssoxy mcp` bridge for a site
to allow, which answers at once and lets the host retry (see below).

"Can be asked" is, in order: the MCP host supports form elicitation (the tool call carries
`ASK`, `crates/webtools/src/mcp.rs`), or, for a page that needs the user, a person at a terminal or
a desktop that shows notifications (ADR 0038, unchanged). Without either, the call stops: no
hidden retry, no other engine, address or browser.

### What the user is asked, and what happens next

The question is a form with no field to fill, as the page checks use: **Accept** says "I did it",
**Decline** and **Cancel** say "not now". A host that gives no answer in five minutes
(`ANSWER_WITHIN`, which the page checks use too) ends the wait. The time includes the question.

| Answer | What the call does |
|---|---|
| Accept | Goes on with the same call: loads the page again (for a site to allow), or watches the tab and goes on (for a page check). A check still in the way, or a site the extension still refuses, ends the call with the failure it had, and a sentence that says the user said they had done it. One question per site and call, never a loop. |
| Decline, Cancel | Ends the call with its failure (`site_not_allowed` for a site to allow, `needs_user` for a check), and says the user chose not to. The host is not asked about that site again in this run. |
| No answer in five minutes | The same, saying so. |
| The host cannot elicit | The failure at once, with `user` saying what to click or do. Nothing is loaded again by ssoxy. |

### A site the extension isn't allowed on (`ssoxy web mcp`)

`site_not_allowed` from the user's browser asks the question above, with the extension's own words
for the click (`user`), and loads the page again after Accept. The permission is the user's alone
(ADR 0030): the extension still asks the browser for it, from a click on its popup, and nothing in
ssoxy clicks it. This is `Web::ask_to_allow`.

A site that is not in ssoxy's own `allow` list is a different question, with a different answer
(**Allow once**, **Always allow**, **No**, which writes `allow`): `Ask::allow`, from ADR 0040,
unchanged. It is asked only in ssoxy's own browser. Under the extension the extension's
permission is the gate (ADR 0040, "Accepted").

### An MCP server whose site the extension isn't allowed on (`run --mcp`, `mcp`)

The command starts anyway, as it does when signed out, and answers each request with the
extension's own words (which name the click) until a later read works. `ssoxy run --mcp` and the
bridge of `ssoxy mcp` call `ssoxy_extension::start_unallowed()` (a per-process switch, as `use_browser` is), which makes
`ExtensionSource` turn `NotAllowed` into `NotReady`, which `run_with_cookie_source` already treats
this way (ADR 0014). The user clicks Allow and the next request works, with no restart. The MCP
host sees a running server, not a failed one. A plain `ssoxy run` in a terminal still stops with
`site_not_allowed` and exit 1, which is the better answer to a person who typed it.

**The bridge (`ssoxy mcp`).** It treats the 401 that `NotReady` gives as a signed-out session
(ADR 0014): it answers `initialize` itself, refuses a request with a URL elicitation of ssoxy's
page on the proxy, checks for the session (`watch`), and tells the host once it is back. The first
version of this ADR left it out, because the elicitation said "Sign in to <origin>", which is not
the user's step. Now the proxy's 401 for a session it can't read (`session_unreadable`) carries
fixed words as the elicitation's message, with the site only: `ssoxy can't read your session for
<origin> yet. If the ssoxy extension lists <host> under "Requested by ssoxy", click its icon and
click Allow there; else ssoxy's stderr says why`. The source's own words are never in it:
the extension's real text is `the ssoxy extension is not allowed to read cookies for <host>. Click
the ssoxy extension icon and click "Allow <site>" under "Requested by ssoxy", or open <origin> in
the browser, click the icon and click "Allow <site>".`, and another source's failure can hold a
path or a profile name, which a host and its model have no use for. They stay on stderr (the log
holds only an error's code, ADR 0044) and, for the click, on ssoxy's page, which is the user's own,
on the loopback. The error a host without URL
elicitation gets has the same fixed words and the page; and the page shows the source's words with
no "you are not signed in", no button to open a login page and a heading of its own (its check
says `unreadable`).

**An exception to "One rule".** The bridge doesn't ask, wait and go on with the same call: it
refuses the call at once with the elicitation, as for a sign-in, and relies on the host retrying
after the `notifications/elicitation/complete` that the bridge sends when a check finds the site
allowed. **That retry is not measured**: what a host does with `-32042` is its own (Claude Code
2.1.334 shows it only for a `tools/call`, and only logs it for a listing). So the five minutes of
`ssoxy web` (ADR 0049) don't apply: the checks run for as long as the host is there, at most every
30 seconds, and read only where a read costs the user nothing, which the extension's does
(`reads_silently`, covered by the test).

The user who isn't told by the host is told by the proxy's notification (once a minute per site,
unless the host opens URLs). **`--ask never` doesn't affect it**, because nothing waits: it differs
from ADR 0049, where `--ask never` wins over a terminal because that wait would hold the call.
`--notify never` and `CI` silence it; `SSOXY_NO_OPEN` doesn't, as in ADR 0049.

### A run's tab stopped at a check (`ssoxy web mcp` actions, the extension)

Two ops are added to the act protocol, with no new `type`, message or permission:

- **`hold {run, tab}`** removes the tab's `declarativeNetRequest` rule, so that the user's answer
  may go on to another host (an identity provider), and keeps the tab as a page read's tab is
  (`keep:<tab>` alarm and session entry, background.js `keptTab`). The answer is `{held: true}`.
  `ssoxy` then brings it to the front and looks at it with the `read` request's `front` and `check`
  ops, which already existed, and with the run's own `read`, which shows nothing off the run's
  sites. The run lives on: any op in it renews its idle timer.
- The next `goto`, `frame`, `aim` or `click` on a held tab guards it again first. There is no
  `unhold` op: ssoxy only reads while the user answers, so nothing acts in an unguarded tab.
  A hand-over (`close` with `keep`) clears the hold's alarm, so the user's tab is never closed by it.

On the `ssoxy` side `Acts::hold` for an extension tab sends `hold`, then reads the tab's address
for the kept-tab ops. `unhold` (the user went elsewhere, or closed it) became async, and hands the
tab over with `close {run, keep}`. `forget_hold` (answered, back on the run's sites) leaves the tab
the run's. An extension that doesn't know `hold` answers `unsupported`, or no `held`: `Acts::hold`
is `None`, and the item stops at `needs_user`, as before.

### A run whose `open` answer is lost

- **`open` carries `run`**, an id ssoxy chose (random, 1 to 2^53 - 1, which a JavaScript number
  holds exactly). The extension keeps the run under it, answers `{run, tab}` as before, and refuses
  an id that is not a positive integer or that a run has (`bad_request`). The run was the first
  tab's id; nothing else read that.
- **A `close` that arrives while its run is still opening waits for it** (`opening` in act.js), so
  a `close` sent after a timeout cannot find nothing and let the run open behind it.
- **When `open` fails for any reason, ssoxy sends `close` with the id it chose.** If the
  extension opened the run, it ends (its tab closes, its rules go); if not, `close` of an unknown
  run is `{}`, as it always was.
- **An answer that never comes is `no_answer`**, whether the host timed out (45 s, ADR 0036) or
  the connection ended first: `ssoxy_extension` used to give a plain error for the second. For an
  action's step the tools answer it as `extension_not_connected`, with the extension's words in
  `message`; any other request (a page read that hit the host's 45 s) keeps the extension's own
  error as it was. The error goes to the caller as soon as the answer is known: the host's 45 s, or
  the client's 60 s read, at most. The `close` follows it in the background.

A lost answer to any other op of a run (`goto`, `read`, ...) ends the action with the same error,
and the tab's `Drop` ends the run (ADR 0022), as before.

### Versions

The behavior is added to protocol 2, which is not bumped: a new field (`run`) and two new ops
(`hold`, and the `held` answer) never change the meaning of a message, and ADR 0036 says an
extension that doesn't know an op answers `unsupported`.

| Extension | What it gets with this ssoxy |
|---|---|
| 0.4.0 | Refused as before (`protocol_mismatch`, ADR 0036): nothing here changes it. |
| 0.5.0 to 0.10.0 | Refused too (`protocol_mismatch`). Behind a native host that started before ssoxy was updated it may still answer for a while, as protocol 1, but `said()` no longer reads its "not allowed" text (#217): that refusal is a plain `failed`, so the ask through the host and `run --mcp` starting while the site isn't allowed don't work with it. A lost connection is `no_answer` whatever the extension. It has no `run`, so a lost `open` can't be closed and ends at the idle timeout, and no `hold`, so a run that needs the user stops at `needs_user`. |
| A protocol-2 build from before this ADR (never in a store) | Everything works as before. `open` ignores `run`, names the run itself, and ssoxy follows the run it names. A lost `open` answer ends at the idle timeout, as before. `hold` answers `unsupported`: the item stops at `needs_user`. |
| The extension in the 0.11.0 release | The whole of this ADR, if it was tagged after this change merged. |

The new ssoxy works with every extension it works with today. The stores serve 0.4.0 while 0.11
waits for review; nothing here changes what 0.4.0 gets.

### What this ADR doesn't do

- **A dialog when the host can't elicit**, for a site to allow, is not built for `ssoxy web`: ADR
  0049 added the wait for a terminal or a notification (`attended`, `--ask never` and `CI` stop it),
  which tells the user in a notification and polls, so a dialog would add a button for nothing: the
  click that matters is in the browser. The bridge's notification is the proxy's (see above).
- **A site not in `allow`, for `run` and `mcp`**, is still `site_not_allowed` at once, before
  anything starts (ADR 0040). Asking for it through the host would need the bridge to start before
  the check, and a way for the answer to write `allow` that no tool call can reach. It is the
  user's own config, and an agent must not widen it. Not built.
- **A URL elicitation to an extension page** (one button that allows the site) is not built. It
  would need a host that opens a `chrome-extension://` address, and a page that can call
  `chrome.permissions.request` (it needs a click on an extension page). Neither was checked with a
  real host: the answer to #164's first open question is "unknown".
- **`ssoxy request` and a site not in `allow`**: `request` stops at once with `site_not_allowed`,
  and `ssoxy web` (ADR 0040) asks "Allow once / Always / No" only because it has the MCP host to
  ask. A plain command has none, and a dialog that writes `allow` on the user's behalf is a
  different decision (the list is the user's own config, and a program that can run `ssoxy` must
  not widen it by clicking a dialog it opened). `ssoxy allow add` stays the way.
- **`ssoxy request` and the extension**: it stops with `site_not_allowed` and the click in the
  error. A wait would sleep inside the blocking read of `run_with_cookie_source`, with no
  clock a test can move, for a command a person or a script just typed. Not built then; built on
  2026-12-14 (#293), with the sleep in an async wrapper of the read that paused time can move:
  [ADR 0049](0049-wait-for-the-allow.md), "Amendment".
- **Actions not allowed in the extension**: an action that lists items reads its page first (the
  plan), through the same wait as `fetch`, so the site is allowed by the time it acts. One with no
  list goes straight to `goto`, which fails the item with the extension's `site_not_allowed`. A
  wait there needs a hook in the steps' `Tab`, or a wrapper that forwards its seven methods, for
  an action nobody has been seen to run first. Not built.

## Evidence

All of it headless: no MCP host and no browser were available.

- A fake MCP host over `rmcp`'s `serve_directly` (`mcp.rs` tests) calls the real `fetch` tool on a
  site the extension refuses until the user allows it, with a host that: accepts after allowing
  (the same call returns the page, one question), declines or cancels (`site_not_allowed`, one
  question), cannot elicit (the error at once, no question), and never answers (`site_not_allowed`
  after 300 s of paused time).
- `tools.rs` tests: the same four, and a user who says yes but whom the extension still refuses
  (two loads, one question), and a user who said no is not asked again in the run.
- `tools.rs` tests also: two loads of one host while the question is open share one question and
  both go on; a no to the extension's question leaves `allow`'s question unsilenced, and the other
  way round (the two use separate state).
- `act/extension/tests.rs`: `open` sends a run id in range; a lost `open` answer is followed by a
  `close` with the same id and a typed `extension_not_connected` failure; a refused `open` is
  closed the same way; `hold` answers (held, `unsupported`, and no `held`) and what `unhold` and
  `forget_hold` send.
- `extension/src/lib.rs`: a connection that ends without an answer reads as `no_answer`.
- `crates/ssoxy/tests/extension.rs`: `run --mcp` starts while the extension answers
  `site_not_allowed`, and its request gets a 401 with the extension's words; so does the bridge of
  `ssoxy mcp`, which stays up and answers `initialize`. The same bridge started with no host
  listening (the case that exited 70 with "not installed") answers `initialize`, tells a call to
  start the browser without the endpoint or the OS's words, and, once a fake host runs and says the
  site isn't allowed, tells the next call to click Allow.
- `bridge.rs`: a source that can't reach the extension until a flag flips: `initialize` answered,
  a listing and a call get `-32042` with the fixed words, the page's check shows the source's
  words, and the call after the flag flips works.
- `bridge.rs` tests (a source that says what the extension says, with a detail, reads silently
  and reads a session once a flag flips): a host that opens URLs gets `-32042` for a listing and
  for a `tools/call`, with the fixed words naming the site and the click, never "Sign in to" or
  the detail; the page's check says `unreadable` and shows the extension's words, and the page its
  own heading; the host hears `notifications/elicitation/complete` once the flag flips and its next
  call works; a host that opens no URL reads the fixed words in the error. The wait for the watch
  is real time (about three seconds): the loopback proxy's requests share the clock, so a paused
  one would end their timeouts at once.
- `crates/extension/tests/act.rs` (needs Chrome, CI only, **not run here**): the id the host
  chooses, a `close` that arrives while the run opens, `hold` freeing the rule and the next `goto`
  guarding it again, the hold's alarm and session entry gone once the tab is guarded again (or it
  would close the run's tab six minutes after the hold), and a hand-over clearing the alarm.

Not measured: a real MCP host showing the form (Claude Code, Claude Desktop), whether a form with
no field shows an Accept button in each of them, and the whole path in a real browser.

## Considered

- **A bumped protocol (3).** Rejected: nothing changes meaning, and ADR 0036 made the number
  rigid on purpose, because a store extension waits days for review.
- **`open` answered again for the same `run`** (so a retry picks the run up instead of ending
  it). Rejected for now: ending the run is the smaller change, and the action starts over anyway;
  a retry would need the tab's guard checked again after a gap nobody saw.
- **A new `front` and `look` op in the act protocol.** Rejected: the kept-tab ops of `read` do
  both already, and the extension stays smaller with `hold` only freeing the rule.
- **Holding the tab while keeping its rule** (the user's sign-in redirect to an identity
  provider would be blocked). Rejected: it breaks the sign-ins this wait is for.
- **Asking in a dialog or a notification when the host can't elicit, for a site to allow.** Built
  by ADR 0049 for `ssoxy web` (the notification and the wait); see above for the bridge.

### The extension can't be used (`run --mcp`, `mcp`)

*Added 2026-12-11.* The same host that shows an exited server as failed also met it when ssoxy
could not use the extension for a reason that only the user puts right: the browser wasn't running
yet (as at the start of a desktop session), the host wasn't registered, or one of the others
below. A registered host with a closed browser already started `run --mcp` signed out (`NotReady`,
ADR 0014), and so did the bridge, but the bridge told the host to click Allow, which is not the
step. The rest was a plain error: exit 70, and a failed server that nobody could restart after the
user ran `ssoxy setup` or started the browser.

The extension's errors are one type, `Unavailable`, with its own words (`why`: the endpoint, the
OS's error), what to do (`ask`: fixed words) and whether a plain command starts anyway (`soft`:
only for a browser that isn't running, or a connected one that isn't the browser asked for).
`ExtensionSource` hands them on as core's `NotConnected { why, ask }` when the command is an MCP
server (`start_unallowed`) or the cause is soft; a plain command still stops with them, exit 70.
The causes, each with its words for the host:

| Cause | `ask` says |
|---|---|
| Nothing listens, a host is registered | Start the browser (named when one is asked for), click the extension's icon if it runs, `ssoxy setup` if ssoxy isn't set up there |
| Nothing listens, another user owns the endpoint (`PermissionDenied`, ADR 0036) | Another user owns the endpoint: run ssoxy as the user who runs the browser |
| No host registered | ssoxy isn't set up in a browser: `ssoxy setup --browser <names>` |
| Every registration points at a missing file | Run `ssoxy setup --browser <names>` again |
| A policy stops the extension | The policy words, and the doc that lists them |
| The extension is connected in other browsers only | Start the one asked for, or pass `--browser <names>` |
| Several browsers connected, none chosen | Pick one with `--browser <names>` or `browser` in the config file |
| The extension is old, or the protocols differ | What is old, and which side updates (the host's own words) |
| The host closed, or did not answer in 15 s (`no_answer`) | The browser didn't answer: try again in a moment, then click the icon |
| Any other answer of the extension | That it failed, with its code; its text is on stderr |
| The site isn't allowed, and a policy stops the extension in some of the browsers only | The click, as without a policy; the policy words are beside it on stderr |

The proxy reads the cause (`Upstream::unreachable`, the `ask`) and answers 401 with the code
`extension_not_connected` in place of `session_unreadable`: the one of ADR 0036 and 0038, whose
description already covers a closed browser, an old extension and an open choice of browser. So a
plain `ssoxy run` with the browser closed, which started the command with a 401 before, answers
`extension_not_connected` now where it said `session_unreadable`.

**Known gap.** An answer the host sent that doesn't parse (a malformed frame, which no released host
or extension sends) is still a plain error: exit 70 at startup, and "click Allow" on a later read.
Giving it words of its own ("update ssoxy and the extension") waits for a case that happens.

**What leaves ssoxy is the `ask`, never the `why`.** The first version of this section put the
source's own first line in the 401 body of `run --mcp` and in the desktop notification (`--notify
auto`), and for the causes that used to exit 70 that first line holds the endpoint's path and the
OS's error. A child prints its 401 and a notification is shown on the desktop, so both now carry
the `ask`, and the page shows the `ask` too. The full `why` goes to stderr (an MCP host keeps it as
the server's log), where the user looks for it: `ssoxy's stderr says why` ends the bridge's
words. It is not written to `log.jsonl`, which never holds an error's text (ADR 0044).

The bridge gives its host the same, as fixed words, and its refusal is not ADR 0038's: it relays a
remote server's own MCP, so a call is refused with `-32042` and an elicitation of ssoxy's page (or an error that
names it), where `ssoxy web` has a `needs_user` tool result. The code is in the 401 and on the
page's check. Each call that reaches the proxy reads the session again, at most every three
seconds (`reread_after`), so a call once the browser is up goes through, with no restart; the
watch checks too and tells the host. What the host is told follows what stands in the way now: the
bridge's check takes the proxy's words, so a browser that started but doesn't allow the site yet
changes "Start the browser" into "click Allow". The host's retry after the elicitation is
unmeasured here too.

**A startup race.** The host (the native messaging host the browser starts) listens only after the
extension's `hello`, so ssoxy that starts before it finds nothing listening, which is the first
row and retries on every call. `no_answer` is the host's own 15 s timeout, or a connection that
closed: a host already listening whose extension doesn't answer, as a browser that is still
loading its profile might. Read from `host.rs`, and not measured at a login, so it is told as a
retry too, and it is one: the next call reads again.

## Consequences

- An MCP server whose browser isn't running yet, or whose host isn't set up, shows as running and
  says what to do, instead of failing and needing a restart. `ssoxy run --mcp` and `ssoxy mcp`
  with no host exit 0 until the host stops them, where they exited 70 (`ssoxy run` still does).
- `ssoxy web mcp` no longer ends a call that the user could end in half a minute, in a host that
  can ask. The agent's own retry is the fallback for the rest.
- An MCP server that waits on the user's click shows as running to its host. Its first requests
  get 401 with the click to make, which an agent can relay.
- The extension grows by about 40 lines in act.js (`opening`, `unguarded`, `actHold`, and the
  hand-over clearing an alarm). No permission, no content script, no `debugger`.
- An extension updated after ssoxy keeps working; ssoxy updated after the extension loses only
  the new behavior.
