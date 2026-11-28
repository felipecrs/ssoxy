# Security model

## What ssoxy does

ssoxy lets a local tool use a web service that you can already use in your browser on the
same machine. It reads the cookies that browser would send to the site and attaches them to
the requests the tool makes through a reverse proxy on `127.0.0.1`.

Everything it does, you could do by hand: open the site, copy the session cookie, and send
requests with it. ssoxy automates those steps so a local tool, usually an MCP server for an
AI agent, can make the calls. The tool gets the access your OS user already has through the
browser, for one site per run, and only while the command runs. The cookies stay in memory.

## Infostealers use the same mechanism

Infostealer malware also reads a browser's cookie store and replays the session. What
differs is who runs it and where the cookies go. An infostealer runs as an attacker's code,
copies the cookies off the machine, and replays them later from somewhere else. ssoxy runs
as your own command, keeps the cookies in memory on your machine, sends them only to the
site you named, and exits with the command.

The capability is the same, so the protections below are about callers that do not already
have your access. Running ssoxy should never give anyone more than your browser already
gives you.

## Threats and protections

### Web pages in your browser

A page you visit could send requests to the proxy port and ride your session (CSRF), or
point its own domain at `127.0.0.1` (DNS rebinding).

- Every request must carry `Host: 127.0.0.1:<port>` or `localhost:<port>`. A rebinding
  attack still sends the attacker's host name, so ssoxy rejects it.
- ssoxy rejects any request that carries an `Origin` or `Sec-Fetch-Site` header. Browsers
  send these on cross-origin requests and on most same-origin ones, and the tools ssoxy
  runs do not.

### Other users on the same machine

Every local user can connect to `127.0.0.1`, so listening on loopback only is not enough on
a shared machine.

ssoxy generates a 256-bit random secret at startup and puts it in the environment variable
named by `--token-env`, which is required. Only the command ssoxy starts gets it, and every
request must send it in `Authorization`: as `Bearer <secret>`, as `<scheme> <secret>` with
another scheme, or as the password of `Basic` with any user name, because API clients differ
in which of these they can send. The secret goes through the environment, never the command
line, since other users can read a process's command line on most systems. ssoxy compares it
in constant time and removes the header before forwarding, so the site sees only the cookies.

### Leaking cookie values

- Cookie values never go to disk, logs or error messages. The `Debug` output of the
  `Cookie` type leaves the value out, and logs name cookies only.
- The cookie jar lives in memory for one run. The only file ssoxy writes is a timestamp per
  site in the OS cache directory, used to open the login page once. The browser extension
  adds a host manifest, its registration and, on Linux and macOS, a socket. None of them holds
  cookies (see below).
- ssoxy keeps the site's `Set-Cookie` headers in its jar and removes them from the
  responses the command sees, so a rotated session cookie never reaches the command.

### Transport

ssoxy checks the site's TLS certificate against the operating system's trust store (rustls
with native roots), so a corporate TLS-inspection proxy that installs its own CA keeps
working. It honours `HTTPS_PROXY` and `NO_PROXY`.

## Windows App-Bound Encryption

Chrome 127 and later encrypt cookies on Windows with a key that only Chrome's elevation
service can unwrap. `rookie-cookies` gets that key by enabling `SeDebugPrivilege` and
impersonating SYSTEM with a token taken from `lsass.exe` or `winlogon.exe`. That needs an
elevated process, and endpoint security products flag it.

ssoxy builds `rookie-cookies` without its `appbound` feature, so the default binary does not
contain that code at all. To opt in, build ssoxy with its `app-bound` feature
(`cargo install ... --features app-bound`) and run it from an elevated terminal. The browser
extension described below needs neither.

## macOS Keychain prompts

On macOS, Chromium encrypts cookies with a key stored in the login Keychain ("Chrome Safe
Storage" and similar). `rookie-cookies` reads that key in-process through Security.framework
instead of running `/usr/bin/security`, so choosing Always Allow grants ssoxy and no other
caller of `security`.

macOS ties that grant to the binary's designated requirement. With ad-hoc signing, the
requirement is the hash of one build, so every update looks like a new program and macOS
asks again. A release signed with a stable identity keeps the same requirement across
updates, so one Always Allow lasts. A self-signed certificate is enough for that, and a
Developer ID also clears the Gatekeeper warning. Releases are not signed with a stable
identity yet, so expect the prompt after each update.

## Browser extension (experimental)

With `--browser extension`, ssoxy gets the cookies from the running browser through the
companion extension in `extension/` and a native messaging host, which is ssoxy started by
the browser. [ADR 0002](docs/adr/0002-browser-extension.md) explains why.

### What the extension can read

- The extension has no access to any site when installed. It reads cookies only for the sites
  you allow from its popup. You can remove a site there or on the browser's extensions page.
- It reads cookies only when the host asks, and answers a site you did not allow with an
  error.
- It returns the cookies the browser would send to the URL ssoxy asked for. ssoxy then applies
  its own cookie selection and drops partitioned cookies that belong to other top-level sites.

### Who can ask

The browser starts only the program named in the host manifest, and only for the extension ID
listed in it. The host then listens on a local endpoint:

- Linux and macOS: a Unix socket with mode 0600, in a directory with mode 0700 under
  `$XDG_RUNTIME_DIR` or the user's cache directory.
- Windows: a named pipe that your user owns and whose ACL allows only your user. It rejects
  remote clients. Before `ssoxy run` sends anything, it checks that your user owns the pipe,
  so another user who creates a pipe with that name first cannot answer it.

Other users on the machine cannot connect. Any program running as your user can, and while the
browser runs it can get the cookies of every site you allowed. On Linux and macOS such a
program could already read the cookie database. On Windows it could not, because of App-Bound
Encryption, so for the allowed sites the extension gives programs running as you more than they
had. Allow only the sites you use with ssoxy, and remove them when you are done.

The extension ID comes from a fixed key in the extension manifest, so anyone can load a copy
with the same ID. Loading an extension takes developer mode and your own action in the browser,
and a program that can do that already controls your browser.

### Cookie values

The host relays messages in memory and never logs, prints or stores them. Its errors name
sites, never cookies. `install-native-host` writes the host manifest, which holds the path to
ssoxy and the extension ID, and on Windows a registry key under `HKCU` that points to it.

## Reporting a vulnerability

Open a private security advisory on the GitHub repository. There is no bug bounty.
