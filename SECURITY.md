# Security model

## What ssoxy is

`ssoxy` lets a local tool use a web service that the **same user** can already use in
their **own browser** on the **same machine**. It reads the cookies that browser would
send to the target and attaches them to requests the local tool makes through a loopback
reverse proxy.

It adds **no privilege**. Everything it does, the user could do by hand: open the site in
their browser, copy the session, paste requests. `ssoxy` only automates those steps so a
local tool (typically an MCP server for an AI agent) can make the calls instead of the
human. The grant is exactly "the access this OS user already has through their browser",
scoped to one target per run, held in memory only for the life of that one command.

## Honest framing: this is the infostealer mechanism

Reading a browser's cookie store and replaying the session cookies is **the same
mechanism infostealer malware uses**. We do not hide that. The difference is entirely in
*who runs it and against whom*:

- An infostealer runs as an attacker's code, **exfiltrates** cookies off the machine, and
  replays them **elsewhere, later, as a different principal**.
- `ssoxy` runs as **the user's own command**, keeps cookies **in memory on the same
  machine**, replays them **only to the target the user named**, and dies with the
  command. Nothing leaves the host.

Because the capability is identical, the threat model below is about defending against
**callers who do *not* already share the user's privileges**, so that `ssoxy` never widens
the blast radius beyond "what this user's browser can already do".

## Threat model and mitigations

### 1. Web pages in the user's browser (CSRF, DNS rebinding)

A malicious web page the user visits could try to reach the loopback proxy port and ride
the attached session.

- **Host allow-list.** Every request must carry `Host: 127.0.0.1:<port>` or
  `localhost:<port>`. A DNS-rebinding attack resolves an attacker domain to `127.0.0.1`
  but the browser still sends the attacker's `Host`, so it is rejected.
- **Reject browser-origin requests.** Any request that carries an `Origin` or a
  `Sec-Fetch-Site` header is rejected. Browsers always attach these on cross-origin (and
  most same-origin) fetches; the legitimate non-browser client does not. This blocks the
  CSRF path even if `Host` somehow matched.

### 2. Other OS users on the same machine

Loopback is reachable by every local user, so binding to `127.0.0.1` is not enough on a
shared machine.

- **Per-run secret.** A 256-bit random secret is generated at startup. With
  `--token-env VAR`, it is exported to the child only, and every request must present it
  as `Authorization: Bearer <secret>`. Most API clients already send their token in that
  header, so the dummy token becomes the lock. The secret is **checked on every request
  and stripped before forwarding** (the real credential is the cookie, never the token).
- Without `--token-env`, only the Host/Origin checks above apply; use the flag on
  shared machines.

### 3. Cookie values must never leak

- Cookie **values** are never written to disk, logs, or error messages. The `Cookie`
  type's `Debug` is redacted; only cookie **names** are ever logged.
- The in-memory jar lives only for the life of the run. Nothing is persisted. The status
  file written for health checks contains only `{target, state, since_unix, pid}` — no
  cookie data.
- `Set-Cookie` headers from upstream are captured into the in-memory jar and **stripped**
  from responses handed to the child, so rotated session cookies are not exposed to it.

### 4. Transport

- Upstream TLS uses the **OS trust store** (`reqwest` with rustls + native roots), so
  corporate TLS-inspecting proxies that inject their own CA keep working. `HTTPS_PROXY`
  and `NO_PROXY` are honoured.
- `Origin` and `Referer` are rewritten to the target so cookie-authenticated writes pass
  the app's CSRF checks. `Location` headers pointing back at the target are rewritten to
  the local proxy URL.

## macOS release signing (required for the no-prompt experience)

macOS Keychain "Always Allow" binds to the binary's **Designated Requirement**. Ship
macOS releases signed with a **stable identity** (self-signed is enough for persistence;
a Developer ID also clears the Gatekeeper warning). Ad-hoc signing changes the designated
requirement on every build, so each upgrade re-prompts. The cookie key is read in-process
via Security.framework (through `rookie-cookies`), **not** by shelling out to
`/usr/bin/security` — so "Always Allow" grants `ssoxy` specifically and does not open the
key to every caller of `security`. See ADR 0001.

## Reporting

Open a private security advisory on the GitHub repository. There is no bug bounty.
