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
  site in the OS cache directory, used to open the login page once. With
  `--devtools dedicated`, the browser also keeps its own profile for ssoxy, as described
  below.
- ssoxy keeps the site's `Set-Cookie` headers in its jar and removes them from the
  responses the command sees, so a rotated session cookie never reaches the command.

### Transport

ssoxy checks the site's TLS certificate against the operating system's trust store (rustls
with native roots), so a corporate TLS-inspection proxy that installs its own CA keeps
working. It honours `HTTPS_PROXY` and `NO_PROXY`.

## DevTools (`--devtools`)

With `--devtools`, ssoxy asks the browser for its cookies over the DevTools protocol and
does not read the cookie files. It uses only the two channels the browser offers for that,
and never attaches a debugging switch to your everyday profile. Chrome 136 and later refuse
that anyway, because it is how infostealers got around App-Bound Encryption.

- `--devtools running` uses the browser's own consent flow. You turn remote debugging on at
  `chrome://inspect/#remote-debugging`, and the browser asks you to allow each connection and
  shows a banner while one is open. Any program running as you can ask while the setting is
  on, so turn it off when you no longer need it, and click Allow only when you just started
  ssoxy.
- `--devtools dedicated` starts a separate profile that ssoxy owns, over a pipe between ssoxy
  and the browser. A pipe has no port, so no other program or user can connect to it. That
  profile holds a login session on disk, like any browser profile, and anyone who can read
  your files can read it. On Windows it is protected with DPAPI, not App-Bound Encryption,
  which Chrome applies only to the default profile. Delete
  `%LOCALAPPDATA%\ssoxy\profiles` (macOS: `~/Library/Application Support/ssoxy/profiles`,
  Linux: `~/.local/share/ssoxy/profiles`) to log out of everything there.

In both modes the browser answers with the profile's whole cookie jar. ssoxy keeps only the
cookies it would send to the site and drops the rest at once, without logging or saving any.

ssoxy respects the policies with which an organization turns this off: `RemoteDebuggingAllowed`
and `DeveloperToolsAvailability`, for Chrome and Edge. Before each read it starts the browser
headless on a throwaway profile, which shows whether either is set, and stops with an error
naming the policy if so. It does not fall back to reading the cookie files or try anything
else.

### `--fetch-in-browser`

This method shares the consent flow and the policy check above, but ssoxy never receives a
cookie: a tab on the site makes each request and returns only the response. Nothing about
the session can leak from ssoxy, and the browser keeps any cookie the site rotates.

The DevTools connection, though, stays open for the whole run, where `--devtools running`
holds it for one read, and while it is open it could do anything the protocol allows in that
browser. ssoxy
uses it only to find, open or close one tab on the site and to run `fetch` in it. Chrome
shows its "controlled by automated test software" bar while the connection is open, so you
can see when it is.

## Windows App-Bound Encryption

Chrome 127 and later encrypt cookies on Windows with a key that only Chrome's elevation
service can unwrap. `rookie-cookies` gets that key by enabling `SeDebugPrivilege` and
impersonating SYSTEM with a token taken from `lsass.exe` or `winlogon.exe`. That needs an
elevated process, and endpoint security products flag it.

ssoxy builds `rookie-cookies` without its `appbound` feature, so the default binary does not
contain that code at all. To opt in, build ssoxy with its `app-bound` feature
(`cargo install ... --features app-bound`) and run it from an elevated terminal.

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

## Reporting a vulnerability

Open a private security advisory on the GitHub repository. There is no bug bounty.
