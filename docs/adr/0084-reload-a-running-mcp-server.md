# ADR 0084: A running MCP server takes up a changed config or a new ssoxy by itself

Status: accepted (2026-12-17). Issue #370. It adds to ADR 0001 (ssoxy is a wrapper you run, not a service), ADR 0014 (`mcp --port`) and ADR 0038 (the output contract), and it changes none of them.

## Context

A host such as mcpproxy, Claude Code or VS Code starts `ssoxy web mcp` or `ssoxy mcp <site>` once and
keeps it for days. The server reads the config file once, when it starts, and runs the program file
it started from. A change to either waited for the user to restart the server by hand, in a host
that often has no button for it. Issue #370 asks for what mmate does: let the user update ssoxy, or
edit its config, without restarting anything.

### What a running server holds

This is what each server read at its start before this ADR, and what it reads now.

| | Before | Now |
|---|---|---|
| `ssoxy web mcp`: `method`, `browser`, `render`, `quiet`, `lang`, `extensions`, `allow`, `points-value`, `log`, the folder of your own sites (`catalog/*.jsonc`) | Once, at start | At the next swap, within seconds of the change |
| `ssoxy web mcp`: `web.settings` (the values of API tools) | At every call (ADR 0076) | The same. It is the one key a swap leaves alone, so that an edit of a key does not cost a swap |
| `ssoxy web mcp`: its plans and tasks waiting for your answer | In memory, 10 minutes | The same. A swap waits until there are none |
| `ssoxy mcp <site>`: the site's flags (`method`, `browser`, `profile`, `login-*`, `env`, `rewrite`, ...) and `allow` | Once: `settings::argv` expands the site into flags and `allowed()` checks it once | At the next swap |
| `ssoxy mcp <site>`: the session with the remote server | Held by the bridge until the host ends it | A new session with the remote server, the old one ended with `DELETE` |
| The program file | The file the host started | The file a restart would run |
| `ssoxy mcp --port`, `ssoxy run`, `run --mcp` and the shims | Once | The same: no host's stdio to keep, or another program's server |

### What mmate does (D:\Repos\modmate, read, not changed)

mmate is an HTTP router, so some of it applies and some does not.

- Config: `router::watch_config` (`src/router.rs:1610-1632`) polls the file's `(mtime, len)` every two
  seconds, loaded in `src/main.rs:670-674`. A change calls `App::reload` (`src/router.rs:551`),
  which swaps one `Arc<Config>` that each request snapshots (`App::cfg`, `src/router.rs:546`) and keeps
  what is bound at start (`listen`, the audit log). A file that does not parse prints `mmate: keeping
  the previous config, {e}` and the router goes on (`src/router.rs:1631`).
- Program: `supervise` (`src/main.rs:716-770`) polls the mtime of its own executable
  (`process::exe_path`, `src/process.rs:183`, cached at start). On a change `process::hand_over`
  (`src/process.rs:191`) starts the new binary and gives it the listening socket (Unix: a duplicated
  descriptor passed as `--fd`; Windows: a `WSADuplicateSocketW` structure written to the successor's
  stdin, `src/process.rs:339`). The old router keeps serving until the new one answers a request of
  its own, then exits (ADR 0001 and 0006 of mmate; `tests/handover.rs`).

Taken over: the two-second poll, the old keeps running until the new one has proved itself, and a
file that does not parse changes nothing. Not applicable: the socket. A stdio server has no listening
socket to give; what it has is a host that holds its stdin and stdout, and a session in the host's
head. And one thing does not carry over from mmate's check: it compares the mtime of the running
file, which never changes when the user installs with mise, where each version is a new folder
(`installs/<tool>/0.13.0/`) and a `global` link moves. The check here asks which file a restart
would run.

## Decision

The process the host starts becomes a relay, and the server runs as its child.

- The relay (`crates/core/src/reload.rs`) holds the host's stdin and stdout for as long as the host
  keeps them. It runs this same program, with the same arguments, as the *worker*
  (`SSOXY_WORKER` in its environment, so that it does not supervise in turn). It passes lines in
  both directions and notes the ones that matter: `initialize` and its answer (for
  `tools.listChanged`), `notifications/initialized`, and which request ids are in flight each way.
  It reads no tool result. It changes one thing: a worker's request reaches the host under an id of
  the relay's (`ssoxy:1`, `ssoxy:2`, ..., counted across workers), also in the worker's cancel, and
  the host's answer goes back under the worker's own id. Each new worker numbers its requests from
  0, so without this a late answer to a dialog the first worker had taken back could confirm a
  question of the second. An answer that fits no open request of the running worker is dropped.
- Every two seconds it looks at a fingerprint of the files (`Print`): the parsed config minus
  `web.settings`, the user's catalog folder, and the program file a restart would run
  (`shim::selected_exe`: the `global` link of a mise install if it is a file, else the file itself,
  else the file of the same name on `PATH`). A comment or a different layout is no change. A change
  must hold for one more look before it counts, so two saves in a row make one swap.
- On a change it starts a second worker, sends it the host's `initialize` again with the same id and
  discards the answer, then `notifications/initialized`. Make before break: while this happens the
  first worker serves the host. A second worker that exits, refuses, or does not answer in 30 seconds
  is killed, and the first goes on. The start is tried again 10 s and then 20 s later, three tries
  in all, and then not until the files change: a program just written may be held by a scanner for
  a moment. It is said once when it first fails and once when it is given up, and logged once.
  With no `initialize` to replay, the second worker is sent a `ping`, which begins no session in
  rmcp: a web server whose stdin closes before a request does ends with 0, not as a failure.
- When the second is ready and nothing is in flight in either direction (a request its sender took
  back with `notifications/cancelled` is not), the relay asks the first with a request of its own,
  `ssoxy/handover` (id `ssoxy:handover`, never a host's). It carries the per-request `_meta` of MCP
  2026-07-28: a host of that version sends no `initialize`, and rmcp then refuses a request without
  it, so such a server was never replaced (up to 0.22.0, whose relays stay that way until their
  host restarts them). A session begun with `initialize` takes the `_meta` too. The worker
  answers whether it is idle: the web server has no call running, no task and no plan waiting for a
  person, and no finished task whose result the host has not read (rmcp keeps one for the host's
  `tasks/get`, nothing else has it, and it drops it a time limit after the call ended: 25 minutes
  with the default engines. A host that never reads it holds the swap that long); the bridge has no request open except the long ones that may be asked again
  (`subscriptions/listen`) and no sign-in asked. On `true` the relay closes its stdin, which ends a
  worker the way the host's EOF does, and holds what the host sends meanwhile (but not an answer,
  which is for the first worker or nobody). When the first has
  ended, the relay sends the held lines to the second, in order, once. On `false` it asks again at the
  next look. If the second dies after the first agreed, nothing can serve the host and the held lines
  are lost: the relay says so and ends with 70 (a failure), so a host that restarts failed servers
  does. Starting a third worker there would need the relay to run without a worker while it
  replays the handshake, which is not worth the code for a window of milliseconds.
- A config that does not parse, a worker that fails to start, and a second that does not answer leave
  the first running. ssoxy says so on stderr and on the desktop (`notify`, so `--notify never` silences
  it), once for that content of the files; a different change tries again. What it says about a
  file that does not parse is where it is wrong (`Config::unreadable`): never what a value was,
  because serde's text quotes it, and a mistyped `web.settings` entry may hold an API key. A warning
  inside the next tool answer (ADR 0038's `warnings`) would be better for a host that shows neither,
  but the relay would have to rewrite tool results to put it there. It is a known gap.
- If both workers announced `tools.listChanged` in their `initialize` answer, the relay tells the host
  `notifications/tools/list_changed` after the swap, since a new config or program can change the
  tools.
- `"reload": false` (top-level, default `true`) and `SSOXY_RELOAD=0` keep the relay from starting.
  `false` in the file also stops the swaps of a running server. It also does not start when stdin is
  a terminal, where there is no host to keep a session for.
- The relay records `reload` events in the local log (ADR 0042): `command`, `outcome`, `duration_ms`.
  The worker records no line for the command's end, and no `running` line either, so each command
  is logged once and the relay's single `running` line is the process's. It does note the command
  for its waits (ADR 0059: "Waiting now" shows an allow or a sign-in the server waits for), and
  writes them, and the `running` line that ends each, under the relay's process id and the relay's
  `at` (`SSOXY_RELAY_PID` and `SSOXY_RELAY_AT`, in its environment). The dashboard decides by both:
  it takes a line for its process only when `at` is within two minutes after the process started
  (`is_that_process`), keeps one entry for lines with the same pid and `at` (`services::load`), and
  ends every line with the same command and `at` with the relay's end line (`services::unended`).
  A worker with its own `at` would show as a second process, and after a swap its lines, hours
  after the relay began, would be taken for another process's. Known limit: when the log is set
  aside, the relay writes its `running` line again, which ends a wait of the worker that is open
  at that moment in the dashboard's eyes, until the worker writes its next line.
- The relay ends on SIGINT, SIGTERM and SIGHUP (Ctrl-C on Windows) by passing the signal to the
  worker and waiting 900 ms for it, as `run` does; `web mcp` ends cleanly on SIGHUP, so a relay that
  died of it would take that cleanup with it.

### Why a relay, and not an exec or a spawn-and-exit in place

| | Relay (chosen) | `exec` the new program | Start the new one and exit |
|---|---|---|---|
| Windows | Same code | No `exec` exists | The host sees its child exit (below) |
| Unix | Same code | Works for the pid | The host sees its child exit |
| Lines a swap can lose | None: the relay owns the pipes | The old process may have read ahead of its stdin: lines in its buffer are gone | Same |
| State that must travel | None: the new worker is told `initialize` again | Each server's own (the bridge has a parent and a child process; one `exec` cannot replace both) | Same |
| A new worker that cannot start | The old keeps serving | The server is gone | The server is gone |
| Cost | A second small process | None | None |

Measured on a Windows 11 PC with a Node 26 host and a Go 1.27 host, and a 25-line echo server that,
on a `handover` line, starts a copy of itself with the same stdio and exits (the scripts are not
kept in the repository; each is under 40 lines):

- Node (`child_process.spawn` with `stdio: ['pipe', 'pipe', 'inherit']`): after the old process
  exited, `'exit'` and `'close'` fired within 5 ms of each other, 1 to 10 ms after the answer. The
  successor started (it wrote its pid to a file) and read nothing: the host's later pings, 1 and
  2 seconds after, went to a pipe the host had already closed.
- Go (`os/exec`, `StdinPipe` and `StdoutPipe`): `StdoutPipe` reached EOF 5 ms after the answer,
  `Wait` returned, and the next `Fprintf` to the stdin pipe failed with "file already closed". The
  Go documentation says `Wait` closes the pipes ([os/exec.Cmd.StdoutPipe](https://pkg.go.dev/os/exec#Cmd.StdoutPipe)),
  and mcpproxy is a Go program.

So on Windows, where `exec` does not exist, a server that replaces itself by starting its successor
makes the host see the server end and stop writing to it. On Unix, `exec` keeps the pid, and the
case against it is the rest of the table: not measured on a Unix machine here, only from reading
the code (`std::os::unix::process::CommandExt::exec` replaces the process image and keeps the
descriptors, and a Tokio reader that has a line half read cannot hand it to the new image).

## Consequences

- Both OSes run the same code, and most of it is tested with a fake clock and fake workers (no
  host, no browser).
- A relay is one more process per server. Measured on this PC (Windows 11, debug build, `ssoxy web
  mcp` idle, four seconds after `initialize`, one run): the relay held 17.0 MB of working set (4.9 MB
  private), the worker 37.5 MB (10.4 MB private). A release build is smaller; it was not measured.
- A swap takes the poll, one look to settle, and the new worker's start. With a Node host driving the
  debug binary over pipes, three edits of the config file took 2.1, 3.8 and 3.8 s to start the new
  worker (the look is every 2 s, so up to 4 s) and 0.18 to 0.20 s more for it to answer `initialize`.
  The first `tools/list` after the swap took 10 to 12 ms.
- The relay is the one part that does not update by itself. It passes lines and has no settings,
  so a restart of the host is what replaces it. A bug in it is the one that needs the host's restart.
- Limits (each is in the docs page): the warning for a config that does not parse is on stderr and
  the desktop, not in the next answer; `mcp --port`, `run` and the shims do not reload; what a host
  set after `initialize` (a log level, a subscription) is not sent again; a host that never sends
  `notifications/initialized` is never swapped; the bridge starts a new session with the remote
  server; the PATH fallback for Homebrew on Linux (the
  file is gone when brew upgrades) is read from the code and not tried.
- The relay reads the files every two seconds on the thread that passes the host's lines (a few
  `stat`s and a parse of the config). A network drive that stalls there stalls the host's traffic
  with it. Not fixed: the look would have to run off the loop (`spawn_blocking`, its answer read
  on the next tick), a change to the relay's loop that this decision does not include.
- When the bridge is replaced, the replayed `initialize` makes the new bridge read the user's
  session and start a session with the remote server before the first one has stepped down. Under
  the `capture` method that could take the screen, and signed out it could open the login page
  (which ssoxy dedupes to one a minute). Not verified: no test signs out, or captures, under a swap.
- The default is on. A server that the user wants frozen sets `"reload": false`. The cost of a
  wrong default on is a relay process and a swap the user did not ask for; the cost of a wrong
  default off is the issue itself.

The protocol between a relay and its worker is the `ssoxy/handover` request, its `{"handover":
bool}` answer (with a `busy` text when it is `false`, which the relay says once when a swap has
waited 30 seconds), and the environment `SSOXY_WORKER`, `SSOXY_RELAY_PID` and `SSOXY_RELAY_AT`. A relay stays the program the host started, so after an upgrade an old
relay runs a new worker: that protocol must keep working across versions, and a change to it needs a
new method name, not a new meaning for this one.

## What was not verified

No real MCP host was used, and no real site: the tests use fake workers, ssoxy's own binary on pipes
(the web server with `"method": "cookies"` and no page loaded, and a bridge to the test crate's fake
remote server), and the host scripts above. The tests of the relay run in CI on Linux, macOS and
Windows (the pull request's `ci` jobs); the host experiments and the measurements were run on
Windows only. Unix `exec` is judged from its documentation, not from a run. The test that counts
the relay's children runs PowerShell on Windows (`pgrep` elsewhere); under a runner with no console
it was not tried.
