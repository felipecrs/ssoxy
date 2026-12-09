# ADR 0005: One binary per method, in a Cargo workspace

Status: superseded by ADR 0025 (2026-12-05), which put the methods left in one `ssoxy` binary. The workspace, `ssoxy-core` and one library crate per method remain.

## Context

ssoxy is a gallery of methods for borrowing the session you are already logged in to in your
browser. One reads the browser's cookie store directly. A browser extension with a native helper
asks the running browser for the cookies. The browser's developer-tools interface reads them over a
debugging port. A fourth lets the browser itself make each request. The last drives the browser's
windows and reads the page back, off the clipboard on Windows and macOS and over the accessibility
bus on Linux; it is an experimental prototype (see ADR 0006 and ADR 0009).

ssoxy started as one crate with one binary. That does not fit a gallery. The methods differ a lot in
what they do on the machine and in what they pull in. The cookie-store method's Windows path
decrypts newer app-bound cookies by impersonating a system account, which endpoint security
products flag. Coming methods will inject keyboard and mouse input, or talk to a browser over a
debugging port. In one binary, every user carries the code and dependencies for methods they will
never run, and a security product that objects to one approach flags the whole tool.

## Decision

ssoxy is a Cargo workspace. `ssoxy-core` is a library crate that holds everything
method-independent: the loopback reverse proxy and its security checks, the cookie jar, expiry
detection, the login-page open, the shared CLI, the hidden `probe` client, and the test harness.
Each method is its own binary crate that depends on `ssoxy-core` and adds only its own cookie source
or request backend plus a thin `main`. The workspace ships `ssoxy-core` and five method binaries:
`ssoxy-cookies`, `ssoxy-extension`, `ssoxy-devtools`, `ssoxy-browser` and `ssoxy-ui`. There is no
bare `ssoxy` binary; `ssoxy-cookies` is the friendly default.

### The seam

`ssoxy-core` defines a trait, `Upstream`, for how one proxied request is fulfilled, and the proxy
loop is generic over it. A method that reads cookies and replays them with a normal HTTP client
reuses core's built-in `CookieReplayUpstream`. That backend is fed by a `CookieSource`: the one
method-specific piece, which hands core the cookies to send and re-reads them after an auth failure.
The cookie-store method supplies a source that reads the browser store; the developer-tools method
supplies one that reads cookies over the browser's debugging interface (a shared `ssoxy-cdp`
library), and reuses the same request path unchanged. A method that proxies through the browser
itself has no cookie to extract, so it implements `Upstream` directly and skips the jar.

```mermaid
graph TD
    cookies["ssoxy-cookies (bin)"] --> core["ssoxy-core (lib)"]
    extension["ssoxy-extension (bin)"] --> core
    devtools["ssoxy-devtools (bin)"] --> core
    browser["ssoxy-browser (bin)"] --> core
    ui["ssoxy-ui (bin)"] --> core

    cookies --> rookie["rookie-cookies + app-bound feature"]
    devtools --> cdp["ssoxy-cdp (lib)"]
    browser --> cdp
    core --> parts["proxy, security, jar, expiry, login, probe"]
    core --> seam["Upstream / CookieSource seam"]
```

Only `ssoxy-cookies` depends on `rookie-cookies` and carries the `app-bound` feature; only
`ssoxy-devtools` and `ssoxy-browser` depend on `ssoxy-cdp`.

## Reasons

### Each method's dependencies stay out of the others

Only `ssoxy-cookies` links `rookie-cookies`, and the `app-bound` feature (the system-account
decryption path) lives only in that crate. A build of any other method cannot pull that code even by
mistake, because the dependency is not in its crate. Cargo enforces the isolation, not a review
comment or a code convention. That is the point of the split.

### Least code per binary

A user installs only the methods they want. The cookie-store binary carries no input-injection
library; a future input-injection binary carries no cookie decryptor. When a security product
objects to one approach, it has one small binary to object to, and the rest keep working.

### One request path for the cookie-replay methods

The proxy, its Host/Origin/token checks, the jar, expiry detection and the login open are written
once in core. Two methods already fulfill requests by replaying cookies, and both reuse that path.
Adding another cookie method is a `CookieSource` plus a thin `main`, not a second proxy.

## Consequences

- Packaging is per method. Each binary ships as `ssoxy-<method>-<target>.<ext>`, and each method is
  its own [packslip](https://packslip.dev) project, `github.com/felipecrs/ssoxy/<method>`, whose
  signed manifest lists that method's archives. mise's packslip backend picks the archive for the
  user's OS and architecture from it. Adding a method is one crate, one entry in the CI `METHODS`
  list and one in its packslip matrix.
- The shared test harness (a fake session-protected upstream and the hidden `probe` client) lives in
  core behind a `testkit` feature. Every method's end-to-end tests drive that same fake server. The
  browser-backed methods launch a real browser on a throwaway profile to reach it, so those tests
  run only when `SSOXY_REQUIRE_BROWSER` is set (CI sets it); a routine check starts no browser, and
  no test ever reads a real session. The feature is off in release builds.
- One version for the workspace. A release tag stamps the workspace package version and the lock
  file in one place, and every binary inherits it.
- Build profiles live at the workspace root; member crates do not set their own.
