# ADR 0064: The quiet client trusts the system's roots as well as the bundled ones

Status: accepted (2026-12-14). Measured on Windows (the machine's real store); macOS, where the
reporter's root lives, is left to CI and the reporter. Amends the last consequence of [ADR
0058](0058-quiet-fetch.md) ("It uses the Mozilla roots that wreq bundles, not the operating system's
store").

## Context

[Issue 312](https://github.com/felipecrs/ssoxy/issues/312): on a Mac with a TLS-inspecting security
tool (its root is in the System keychain, so Chrome and Safari trust it), `ssoxy web fetch
https://github.com/...` failed with `could not connect for the quiet client ([CERTIFICATE_VERIFY_FAILED])`
and a hint that sent the user to `web.quiet: false`, which a managed Mac can't use either (the
browser's remote debugging is off by policy, #246). The proxy's own client and the rest of ssoxy
already read the system's store through reqwest (`rustls-platform-verifier`); only the quiet client,
wreq on BoringSSL, verified against the compiled-in `webpki-root-certs`.

## Evidence

- wreq 0.16.5 offers no platform verifier. `CertStoreBuilder::set_default_paths` loads OpenSSL's
  default files (`SSL_CERT_FILE`, `SSL_CERT_DIR`, or the paths BoringSSL was built with), and there
  are none on macOS or Windows, where the roots live in the keychain and the certificate store.
  `tls_cert_store` replaces the bundled roots; there is no call that adds to them.
- `rustls-native-certs` 0.8.5 (Security.framework on macOS, the certificate store on Windows,
  OpenSSL's probe on Linux; `SSL_CERT_FILE` or `SSL_CERT_DIR`, when set, replace the store on every
  platform) and `webpki-root-certs` 1.0.12 were already in `Cargo.lock`, through reqwest and wreq.
  The change adds two direct edges from `ssoxy-webtools` and no package.
- A root in the store changes nothing the server sees. The store is not part of the ClientHello:
  the JA3 and JA4 tests (`the_quiet_client_opens_a_connection_as_chrome_does` and the rest of
  `quiet::fingerprint`) pass unchanged.
- Reading the store takes 6 ms for 48 roots on Windows 11 (debug build), once per run.
- A store that can't be read (a missing `SSL_CERT_FILE` here) gives one line on stderr and a client
  with the bundled roots, as before. Checked by pointing `SSL_CERT_FILE` at a file that isn't there.
- While proving this, the reporter's message turned out to carry the wrong hint. wreq files a
  refused certificate as `Connect`, with BoringSSL's error stack as the cause, so `is_tls()` was
  false and `HINT_TLS` could never show; the `HINT_REACH` text appeared instead. The deepest
  cause being an error stack now picks the TLS hint.
- A loopback TLS server whose certificate no bundled root vouches for fails with the TLS hint, and
  answers once its certificate is among the roots the client is built with
  (`a_root_the_machine_trusts_is_trusted_and_the_check_is_never_off`).

## Decision

The quiet client's store is the bundled Mozilla roots plus every root of the system's store,
read when the client is made. Nothing is configured, because the case is a root the user already
trusts machine-wide. The bundled roots stay in the union, so a store that is empty or unreadable
leaves the client where it was. Verification is never off, and no option turns it off. `HINT_TLS`
names the system's store and `SSL_CERT_FILE`, and keeps `web.quiet: false` for a root that is only
in the browser.

## Alternatives

- **`web.tls.roots`, a list of PEM paths** (the issue's first idea). Needs the user to find and
  export a root they already installed, a config key, a schema entry and docs for it, and it
  doesn't help the next machine. Not needed: `SSL_CERT_FILE` already names a PEM where the
  system's store has no place for it. Add it when someone has a root that belongs in neither.
- **The system's store alone**, as the proxy's client does. It would also drop a bundled root the
  system lacks (a minimal container with a stale bundle), a regression for a machine that worked.
- **Add `rustls-platform-verifier` to the quiet client.** wreq's TLS is BoringSSL with a custom
  verification store, not rustls, so it has nowhere to plug in.

## Consequences

- A root installed system-wide now works for the quiet client and for the proxy's client alike. The
  quiet client trusts the bundled roots plus the system's store, the proxy's client the system's
  store only. [Company machines](../../site/src/content/docs/guides/company-machines.md) says
  where to install a root.
- A root the user has installed system-wide is trusted by the quiet client, as it is by every
  other program on the machine. A machine with a rogue root in its store had that exposure already.
- A root only in Chrome's own store (a browser policy) still fails, with the TLS hint.
