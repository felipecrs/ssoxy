# ADR 0001: Run as a wrapper per command, not as a background service

Status: accepted (2026-11-27). Amended by ADR 0002 (2026-11-28), whose native messaging host lives as long as the browser, and by ADR 0014 (2026-12-03), whose `serve` runs until stopped.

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
  the login Keychain ("Chrome Safe Storage" and similar). `rookie-cookies` reads it by running
  `/usr/bin/security`, so the prompt names that Apple tool, not ssoxy. Always Allow ends the
  prompts and lasts across ssoxy updates, but it lets any process of the user read the key, so
  [SECURITY.md](../../SECURITY.md#macos-keychain-prompts) leaves careful users with Allow, which
  covers one read. Each wrapper reads the key at startup and again after an authentication
  failure, so five wrapped servers mean five prompts when the host starts them and five more
  after their session expires. A daemon would read once and prompt once. The wrapper stays
  because the lifecycle work above costs more than those prompts; an optional daemon (see
  Consequences) remains the way out if they turn out to matter more.

  Signing ssoxy differently doesn't change these prompts, since `security` is the program
  asking. If ssoxy read the key in-process, Always Allow would cover only ssoxy, and making it
  last across updates would need a signature with a stable `teamid:` partition
  ([SECURITY.md](../../SECURITY.md#why-signing-alone-doesnt-fix-it)). Developer ID is the
  certificate for Mac software distributed outside the Mac App Store
  ([Apple](https://developer.apple.com/help/account/certificates/certificates-overview/)), and
  Apple issues it only to members of the Apple Developer Program
  ([Apple](https://developer.apple.com/help/glossary/developer-id-certificate/)). A free Apple
  Account gets an Apple Development certificate whose leaf carries the Mac Development
  extension, so it would get a stable partition too
  ([Apple WWDR CPS v2.0](https://images.apple.com/certificateauthority/pdf/Apple_WWDR_CPS_v2.0.pdf),
  §4.2 and §4.11.23). But Apple issues that certificate so an app can be tested (CPS §2.2.26),
  and the [Xcode and Apple SDKs Agreement](https://www.apple.com/legal/sla/docs/xcode.pdf)
  §2.2.A(iv) allows Apple's services, certificate issuance included, solely to test and develop,
  so public releases can't use it.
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
