# ADR 0001: Process model — ad hoc wrapper, not a system service

Status: accepted (2026-11-27)

## Context

`ssoxy` lets a local tool reach a web service that is behind browser-only SSO, by
reading the current user's own browser cookies and attaching them to a loopback
reverse proxy the tool talks to. The question is *how the tool runs*: a short-lived
wrapper launched per command, or a long-lived background service (daemon) that
proxies for many clients.

The main consumer is MCP (Model Context Protocol) stdio servers configured inside an
AI host (Claude Desktop, VS Code, etc.). The host spawns the server as a child
process and supervises it.

## Decision

**Ad hoc wrapper only.** `ssoxy run --target <url> -- <command>` reads cookies, starts
a loopback proxy, spawns the command with the proxy URL injected, forwards the child's
exit, and goes away. No daemon, no tray, no service registration, no autostart.

## Why

### A daemon's cost is mostly cross-platform lifecycle UI

A background service needs a lifecycle surface on every OS: a tray icon or menu bar
item, a login item / autostart entry, service registration (launchd, systemd user
units, Windows services or Task Scheduler), plus start/stop/status/upgrade handling.
That is the bulk of the cross-platform engineering and the bulk of the bug surface,
and it exists only to keep a process alive that the MCP host is already willing to
spawn on demand.

### The host already supervises lifecycle

MCP hosts spawn and restart their servers. So expiry can be a *clean exit*: open the
browser at the login URL, print one actionable line to stderr (which hosts surface in
their server status), and exit non-zero. On restart the wrapper re-reads fresh cookies.
No resident process is required to "watch" the session.

### Counterpoints — verified before deciding

- **macOS Keychain prompts.** Chromium cookies on macOS are AES-128-CBC encrypted with
  a key stored in the login keychain ("<Browser> Safe Storage"). Each new process that
  reads it gets an Allow / Always Allow prompt. A per-command wrapper would prompt every
  run *unless* "Always Allow" persists. Research (developer reports, not Apple docs)
  confirms: Keychain "Always Allow" binds to the app's **Designated Requirement**. An
  **ad-hoc** signature's requirement is the hash of that exact build, so every rebuild/
  upgrade is a stranger and prompts again; a build signed with a **stable identity**
  (even self-signed) has a requirement that survives upgrades, so one "Always Allow"
  holds. This only works if the key is read **in-process** through Security.framework
  (which is how the `rookie-cookies` crate does it), not by shelling out to
  `/usr/bin/security` (which would grant *every* caller of `security`). **Conclusion:**
  the prompt is a release-signing problem, not a reason for a daemon — sign macOS
  releases with a stable identity (see SECURITY.md). This removes the strongest daemon
  argument.
- **Several wrappers at once.** A user may run 5+ wrapped servers against the same
  target. One expiry must not open 5 browser tabs. Handled without a daemon: browser
  opens are deduped per target via a timestamp file under the OS cache dir
  (`src/expiry/login.rs`, `open_once`).
- **Cost of re-reading cookies.** We seed an in-memory jar once at startup and only
  re-read + decrypt the cookie DB on an auth failure (then retry once). Steady-state
  requests pay nothing for cookie I/O. So per-request DB reads — the thing that would
  argue for a caching daemon — do not happen.

## Consequences / chosen defaults

- `--on-expiry=fail` is the **default**: on confirmed expiry the proxy answers the child
  a clear `401` and keeps running, so the next client call re-reads cookies after the
  user logs in — no host restart needed, no lost process. `--on-expiry=exit` is offered
  for hosts that prefer a restart (the wrapper exits `75`/`EX_TEMPFAIL`).
- A machine-readable per-target status file is written under the OS cache dir
  (`src/expiry/status.rs`) so external health checks can read session state without a
  daemon or an API.
- One target per `run`. Multiple targets per run were considered and rejected: it would
  force path-prefix routing on the proxy, but clients build URLs with `new URL(path,
  base)` which drops path prefixes, so prefix routing is unreliable. Run one wrapper per
  target instead.
- If a headless daemon is ever justified (e.g. a client that cannot tolerate any restart
  and needs a warm session pool), keep it **optional and headless** — no tray, reusing
  these same modules — rather than making it the default.
