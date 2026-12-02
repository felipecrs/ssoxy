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

### Nothing has to stay resident

MCP hosts start their servers on demand and restart one that crashes, so ssoxy only needs to
live as long as the command. An expired session needs no resident watcher either: ssoxy
answers the command with a `401`, prints one line to stderr (hosts show it in the server's
status), and opens the login page. The next call reads the cookies again, so once the user
has logged in it works without a restart.

### Counterpoints checked before deciding

- macOS Keychain prompts. On macOS, Chromium encrypts cookies with AES-128-CBC and a key from
  the login Keychain ("Chrome Safe Storage" and similar), and each new program that reads the key
  gets an Allow / Always Allow prompt. A wrapper started per command would prompt on every
  run unless Always Allow sticks. Corrected 2026-12-02: this point first said `rookie-cookies`
  reads the key in-process and that a self-signed identity would make one Always Allow last.
  Neither holds. `rookie-cookies` runs `/usr/bin/security`, so Always Allow goes to that Apple
  tool. It lasts across ssoxy updates, and it also lets any process of the user read the key.
  An in-process read would scope the grant to ssoxy, but for code without a Developer ID,
  self-signed included, macOS pins the grant to each build's hash, so every update would ask
  again ([SECURITY.md](../../SECURITY.md#macos-keychain-prompts)). How the key is read and how
  releases are signed decide this. A daemon is replaced on update too, so it would not do better.
- Several wrappers at once. A user can run five or more wrapped servers against the same
  site, and one expiry must not open five browser tabs. ssoxy dedupes login pages per site
  with a timestamp file in the OS cache directory (`src/expiry/login.rs`, `open_once`),
  which needs no daemon.
- Cost of reading cookies again. ssoxy fills an in-memory jar once at startup and reads and
  decrypts the cookie database again only after an authentication failure, then retries
  once. Normal requests do no cookie I/O, so a cache in a daemon would save nothing. The cost
  of one read has not been measured; the design keeps it off the request path either way.

## Consequences

- After a confirmed expiry the proxy answers `401` and keeps running, so the process keeps
  its state and the host restarts nothing. Amended 2026-11-27: the first version also had an
  `--on-expiry=exit` mode and a per-site status file for health checks. Both were removed
  because the `401` and the stderr line already cover recovery, and no host needed either.
- One site per `run`. Several sites in one run would need routing by path prefix on the
  proxy, and clients that build URLs with `new URL(path, base)` drop the prefix, so that
  routing would break. Run one wrapper per site.
- If a daemon ever becomes necessary, for example for a client that cannot tolerate a
  restart, it should be optional and headless (no tray) and reuse these modules.
