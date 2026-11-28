# ADR 0001: Run as a wrapper per command, not as a background service

Status: accepted (2026-11-27)

## Context

ssoxy lets a local tool reach a web service behind a browser-only login. It reads the
current user's browser cookies and attaches them to the requests the tool sends through a
reverse proxy on loopback. This record decides how ssoxy runs: as a short-lived wrapper
started for each command, or as a long-running background service (a daemon) that proxies
for many clients.

Most users will run MCP stdio servers configured in an AI host such as Claude Desktop or
VS Code. The host starts each server as a child process and supervises it.

## Decision

ssoxy is a wrapper only. `ssoxy run <url> -- <command>` reads the cookies, starts a loopback
proxy, starts the command pointed at it, passes on the command's exit code, and exits. There
is no daemon, tray icon, service registration or autostart entry.

## Reasons

### Most of a daemon's cost is lifecycle work on each OS

A background service needs a way to be started, stopped and seen on every OS: a tray or menu
bar icon, a login item, a service definition (launchd, systemd user units, Windows services
or Task Scheduler), and upgrade handling. That is most of the cross-platform work and most of
the places for bugs, and it would only keep alive a process that the MCP host already starts
on demand.

### The host already supervises the process

MCP hosts start and restart their servers, so an expired session can end in a clean exit:
open the login page, print one line to stderr (hosts show it in the server's status), and
exit non-zero. On restart, ssoxy reads fresh cookies. Nothing has to stay resident to watch
the session.

### Counterpoints checked before deciding

- macOS Keychain prompts. On macOS, Chromium encrypts cookies with AES-128-CBC and a key from
  the login Keychain ("Chrome Safe Storage" and similar), and each new program that reads the key
  gets an Allow / Always Allow prompt. A wrapper started per command would prompt on every
  run unless Always Allow sticks. Developer reports (Apple's documentation does not cover
  it) agree that Always Allow is tied to the program's designated requirement. An ad-hoc
  signature's requirement is the hash of one build, so each rebuild or update prompts again.
  A stable signing identity, even a self-signed one, keeps the requirement across updates,
  so one Always Allow lasts. That holds only if the key is read in-process through
  Security.framework, which is what `rookie-cookies` does; shelling out to `/usr/bin/security`
  would grant every caller of that tool. The prompt is therefore a release-signing problem,
  and a daemon would not solve it any better.
- Several wrappers at once. A user can run five or more wrapped servers against the same
  site, and one expiry must not open five browser tabs. ssoxy dedupes login pages per site
  with a timestamp file in the OS cache directory (`src/expiry/login.rs`, `open_once`),
  which needs no daemon.
- Cost of reading cookies again. ssoxy fills an in-memory jar once at startup and reads and
  decrypts the cookie database again only after an authentication failure, then retries
  once. Normal requests do no cookie I/O, so a cache in a daemon would save nothing. The cost
  of one read has not been measured; the design keeps it off the request path either way.

## Consequences

- `--on-expiry=fail` is the default. After a confirmed expiry, the proxy answers the command
  with a `401` and keeps running, so the next call reads cookies again once the user has
  logged in. The host restarts nothing and the process keeps its state. `--on-expiry=exit`
  exits with `75` (`EX_TEMPFAIL`) for hosts that prefer to restart the server.
- ssoxy writes a small status file per site in the OS cache directory
  (`src/expiry/status.rs`), so health checks can read the session state without a daemon or
  an API.
- One site per `run`. Several sites in one run would need routing by path prefix on the
  proxy, and clients that build URLs with `new URL(path, base)` drop the prefix, so that
  routing would break. Run one wrapper per site.
- If a daemon ever becomes necessary, for example for a client that cannot tolerate a
  restart, it should be optional and headless (no tray) and reuse these modules.
