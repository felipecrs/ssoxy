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

One exception: an app that renews or rotates the session for whoever uses it can leave ssoxy
with a session of its own. Argo CD renews a token close to its expiry, and Grafana rotates its
session token on a schedule, as its web page does. Once ssoxy holds such a session, signing
out in the browser doesn't end ssoxy's access while ssoxy runs. ssoxy loses it when it exits,
since the token is only in its memory. The session itself stays valid in the app until it
times out or you revoke it there (in Grafana, under Profile > Sessions). See
[Logging out](https://ssoxy.felipecrs.com/recipes/mcp-servers/argocd/#logging-out) and
[Session token rotation](https://ssoxy.felipecrs.com/recipes/mcp-servers/grafana/#session-token-rotation).

## Threats and protections

### Web pages in your browser

A page you visit could send requests to the proxy port and ride your session (CSRF), or
point its own domain at `127.0.0.1` (DNS rebinding).

- A request that gets your session must carry `Host: 127.0.0.1:<port>` or `localhost:<port>`,
  or, made to ssoxy as the command's HTTP proxy, `ssoxy.invalid` on port 80, or come through
  the tunnel to the site. A request line with an absolute URL wins over `Host`, as RFC 9112 says.
  A rebinding attack still sends the attacker's host name, and nobody can point `ssoxy.invalid`
  anywhere, so ssoxy rejects it. A request to ssoxy as a proxy for another host needs the token
  and never gets the session.
- At ssoxy's own names, `{url}` and `http://ssoxy.invalid`, ssoxy rejects any request that carries
  an `Origin` or `Sec-Fetch-Site` header, except on `mcp`'s own sign-in page at
  `{url}/.ssoxy/sign-in`, which has its own checks (see [Serving over HTTP](#serving-over-http)). Browsers send these on
  cross-origin requests and on most same-origin ones; a command usually sends neither, though a tool
  that imitates a browser may, and then gets `403` there. `ssoxy request`'s own call is the other
  exception: it carries the token, which no page has, and sends the headers its caller gave with
  `-H`. Inside the tunnel to the site, those
  headers decide instead (see [HTTPS through the proxy](#https-through-the-proxy)), and an `http://`
  request through `{proxy}` to any other host, or to the site's own `http://` URL, goes out as it
  came, without the session, except to a loopback, private or other special-use address, which ssoxy
  refuses. As the command's HTTP proxy, it also rejects a `Referer` from anywhere but
  `ssoxy.invalid` or the site: a browser sends no `Origin` on a `GET` without CORS, and no
  `Sec-Fetch-*` to `http://`.
- That leaves a page in a browser that uses `{proxy}` and sends no `Referer`: the browser answers
  ssoxy's `407` with the token it holds, so the page's `http://ssoxy.invalid` request gets the
  session. Another site's page still can't make ssoxy open or notify anything, since a request there
  with a browser's `User-Agent` counts as a page's, though the site's own pages served there can
  (see [HTTPS through the proxy](#https-through-the-proxy)). A browser that uses `{proxy}` must
  leave `ssoxy.invalid` out of its proxy (in Playwright, `bypass: "ssoxy.invalid"`), so it can't
  resolve that name at all, and reach the site at its own `https://` URL, through the tunnel. The
  recipes in [the scraper recipes](https://ssoxy.felipecrs.com/guides/scrapers/) do.

### Other users on the same machine

Every local user can connect to `127.0.0.1`, so listening on loopback only is not enough on
a shared machine.

ssoxy generates a 256-bit random secret at startup and puts it in place of `{token}` in
`--env` values, and refuses to start when none has `{token}` or `{proxy}`. Only the command ssoxy
starts gets the secret, and every request must send it in `Authorization` or
`Proxy-Authorization`: as `Bearer <secret>`, as `<scheme> <secret>` with another scheme, or as the
password of `Basic` with any user name, because API clients differ in which of these they can send.
`{proxy}` puts it in an HTTP proxy URL, `http://ssoxy:<secret>@127.0.0.1:<port>`, whose password
HTTP clients send in `Proxy-Authorization` themselves. The secret goes through the environment,
never the command line, since other users can read a process's command line on most systems: ssoxy
refuses `{token}` and `{proxy}` in the command's arguments. ssoxy compares it in constant time and
never forwards it: it drops `Proxy-Authorization` and every `Authorization` field that contains the
secret, as written or Base64-encoded. Another `Authorization` field is the command's own
credentials for the site, and goes on ([ADR 0013](docs/adr/0013-proxy-authorization.md)).

What the command prints shows the site's own URLs, not ssoxy's
([ADR 0016](docs/adr/0016-show-the-sites-own-urls.md)), so one can come back to the command: an
MCP server gets a link it returned in a tool's arguments, or you paste a printed link into a CLI.
Called with the site's URL, the command skips ssoxy and may send the site the secret as its
credentials. With `--mcp`, ssoxy maps the site's URLs in what an MCP host sends back to the
address the command was given, so a stdio server's calls still go through ssoxy. A URL you type or
paste into a command goes as it is. The site then gets a credential that means nothing to it: the
secret is valid only for that run and only on `127.0.0.1`, and it goes only to the site you named.

As the command's proxy, ssoxy adds your session only for the site: at `http://ssoxy.invalid`, which
stands for it, and over HTTPS at the site's own host and port. Any other `http://` host, the site's
own `http://` URL, and a `CONNECT` to any other host go through without the session. All of them
need the token, and none goes to a host with a loopback, private or other special-use address, which
a web page could reach through a name it rebinds: put an internal host the command needs in
`NO_PROXY`. ssoxy sends that `http://` through the proxy it was started with, if any, and dials a
`CONNECT` directly. `.invalid` names don't resolve (RFC 6761), so a command that skips its proxy,
because it ignores the proxy variables or a `NO_PROXY` entry matches, fails at the DNS lookup and
sends nothing. That holds while the resolver answers `.invalid` names with NXDOMAIN: a search domain
with a wildcard record, or a resolver that rewrites NXDOMAIN answers, could give `ssoxy.invalid` an
address. When `--env` puts `{proxy}` in one of `HTTP_PROXY` and `http_proxy`, ssoxy sets the other
spelling too, unless `--env` sets it, and the same for `HTTPS_PROXY`: curl, Python and Node.js
prefer the lowercase name and Go the uppercase one, so a proxy the command inherits in the other
spelling would otherwise get its requests, its own credentials included.

### HTTPS through the proxy

For a site on `https://`, ssoxy makes a CA at start, signs one certificate for the site's host with
it, and drops the CA's key, so nothing can sign with it again. The key never touches disk. A name
constraint limits the CA to the site's host and, as RFC 5280 has it, that host's subdomains; for a
site at an IP address, to that address. A client that trusts the CA as a root, as curl, Node.js
and Python do, still checks every other site's certificate as usual. Chromium's
`--ignore-certificate-errors-spki-list` is looser: it takes any chain that holds the CA's
certificate, for any host, with no signature check. So with that flag the certificate must stay
private, or anyone who holds it and sits on the browser's path could stand in for any site. `{ca}`
writes it to a temporary file only you can read (mode 0600 on Linux and macOS; Windows gives each
user a temporary folder), which goes with the run, or stays behind if ssoxy is killed. Trust it per
command (`--cacert`, `NODE_EXTRA_CA_CERTS`, the SPKI flag), never in a desktop browser's profile or
the system's store.

Before it drops the key, the CA also signs an empty CRL, and the site's certificate names it at
`http://127.0.0.1:<port>/.ssoxy/crl/<random>.crl`. ssoxy answers that one path without the
secret, since Windows fetches it (CryptoAPI, for the curl that comes with Windows) without the command's
proxy or credentials: it holds the CA's name and nothing else. Windows' TLS refuses a certificate
whose revocation it can't check, so no command needs to turn that check off. Windows keeps each
CRL it fetches in its URL cache, a few hundred bytes per run that checks one.

The tunnel is for browsers and scrapers. A browser's requests keep their `Origin`, `Referer` and
`Sec-Fetch-*`; a command's get the site's `Origin` and `Referer`, as at `{url}`. ssoxy follows Fetch
Metadata to decide what gets your session:

| `Sec-Fetch-Site` | Your session |
| --- | --- |
| none (a command), `none`, `same-origin` | yes, with the site's CSRF tokens, as for any request through ssoxy |
| `same-site` | for reads (`GET`, `HEAD`, `OPTIONS`) only |
| `cross-site` | never, not even a link to the site: ssoxy can't tell a `SameSite=Lax` cookie from a `Strict` one |

A request with `Sec-Fetch-Storage-Access` (Chromium's Storage Access API) counts as `cross-site`.
ssoxy answers `403` to another site that loads the site in a frame (`Sec-Fetch-Dest` `iframe`,
`frame`, `embed` or `object`): inside it, the site's own page would send `same-origin` requests with
the session, driven by the page around it. A sibling subdomain's frame follows the `same-site` row.
Any other request goes to the site without the session and without tokens. A browser that sends
`Origin` but no `Sec-Fetch-Site` gets the session only when `Origin` is the site's. A client that
sends Fetch Metadata counts as the page it claims to be: with `same-site`, its writes go without the
session. A same-site write gets no session.

In the tunnel, a redirect goes to the client, which follows it itself; only one to the login page's
host (`--login-url`) counts as an expired session. Only a command's request, or a page the user
opened, may open the login page or notify when it finds the session expired, and ssoxy tells them
apart by the headers it sees. In the tunnel, `Sec-Fetch-Site` decides, as the table says: a request
with none, or with `none`, is a command's or the user's. At `http://ssoxy.invalid`, a request with
`Sec-Fetch-Site` gets `403`; one whose `User-Agent` names a browser or engine (such as
`AppleWebKit/`, `Gecko`, `Firefox/`, `Chrome/`, `Safari/`, `Trident/`, `Servo/`, `Ladybird/`,
`NetSurf/` or `Lightpanda/`) is a page's; anything else is a command's, PowerShell's `Mozilla/`
included, since it names none. Tools that imitate a browser (got-scraping, impit, yt-dlp, curl_cffi)
can land in any of these, depending on the fingerprint they pick, so check what yours sends. Another
site's page can't send another `User-Agent` there: Chromium ignores the one a page sets, and Firefox
sends it only after a CORS preflight that carries `Origin`, which ssoxy refuses (tested with
Chromium 159 and Firefox 152, in `no-cors` and `cors` mode, from a page and a Worker). Script on the
site's own pages, served at `http://ssoxy.invalid` to a Firefox-based browser that doesn't bypass
that name, can send another `User-Agent` with a same-origin fetch, and its `Referer` is its own, so
ssoxy acts as for a command: it may open the login page, notify, read Chromium's cookies (which can
ask for your keychain). Bypassing `ssoxy.invalid`, as these docs
require, prevents it: the browser then can't load that origin at all. Apify's browser actors can't
bypass it, and three of them can run Firefox: Playwright Scraper (`launcher: firefox`), Camoufox
Scraper, and RAG Web Browser in its image. The Playwright `route` hook in the [scraper recipes](https://ssoxy.felipecrs.com/guides/scrapers/) was
tested with Crawlee's `PlaywrightCrawler` in Chromium, as Playwright Scraper runs by default; it is
expected to cover Playwright Scraper on Firefox and Camoufox Scraper, but wasn't run there. RAG Web
Browser takes no hooks. Any other request, the site's own pages' in the tunnel included, gets
ssoxy's `401` and opens nothing, so another site's page can't make ssoxy open windows. A page's
request, in the tunnel or at `http://ssoxy.invalid`, reads the session again only where a read shows
nothing and starts nothing: Firefox's cookie database or the extension. Chromium's cookies are not read for it, since on macOS the read can ask for your login
password, on Linux to unlock the keyring, and on Windows it can start the browser; its `401` says to
sign in and run the command again, which reads them, or to use a method that reads silently. Those
reads come at most once every 10 seconds, and a `401` in between says when to retry (`Retry-After`),
or repeats the error the last read met. Requests at the same moment share one read. A WebSocket inside the tunnel
gets `501`, as at `{url}`.

ssoxy dials a `CONNECT` to any other host directly, past the proxy that its own requests use
([Company machines](https://ssoxy.felipecrs.com/guides/company-machines/#proxies-and-tls-inspection)). On a network
that allows the internet only through that proxy, those hosts fail with `502`.

A browser that can't take `bypass` stays open to one blind attack: any page it loads can send a
`GET` to `http://ssoxy.invalid/<path>` with no `Referer`, `Origin` or `Sec-Fetch-*`, an `https://`
page by navigating there or opening a window (a fetch from it is mixed content, which the browser
blocks), an `http://` page with a fetch too. The browser answers ssoxy's `407` with the token, so
that `GET` reaches the site with your session. The page can't read the answer, but a `GET` that
changes something on the site still runs. Apify's browser actors are such browsers: their input
takes no Chromium arguments. A `preNavigationHooks` that aborts requests to `ssoxy.invalid` closed
it in a test with Crawlee's `PlaywrightCrawler` in Chromium, as Playwright Scraper runs by default,
and is expected to for Camoufox Scraper, where it wasn't run; for Web and Puppeteer Scraper it
closes all but what a new window sends while it first loads; RAG Web Browser takes no hooks. ssoxy
accepts what is left, and [the scraper recipes](https://ssoxy.felipecrs.com/guides/scrapers/#an-open-source-apify-actor) says so
next to their recipe. ssoxy can't tell them apart by their headers, which tools that imitate a
browser fake.

### Calls without the token

Some tools call a public endpoint without the token: SonarSource's SonarQube MCP server checks
SonarQube's version that way when it starts. With `--allow-anonymous`, ssoxy passes on a request
that carries no `Authorization` or `Proxy-Authorization` header at all, without your session. No
cookie goes with it, it gets none of the CSRF tokens below, and ssoxy drops the `Set-Cookie`
headers of the answer, so a caller cannot plant a cookie in the session ssoxy replays. The checks
against web pages above run first, and a request with a wrong token is still refused. A request to
ssoxy as the command's HTTP proxy is never anonymous: `{proxy}` gives the command the token, so one
without it gets the 407 that .NET waits for before it sends the token. The site's answer comes
back as it was sent: a `401` there is not your session expiring, so ssoxy reads nothing and opens
no login page.

Any local user can then make such calls through the port, and gets what calling the site from
your machine would give them. The calls go out through the `HTTPS_PROXY` ssoxy was started with,
so if that variable holds proxy credentials, those serve the call too.

It is off by default. Without the flag, a tool that fails to send the token gets ssoxy's
`bad_token` error. With it, the tool gets the site's anonymous answer instead, and some sites
answer that with data: Wikipedia's API tells an anonymous caller it is `"anon"` rather than
refusing it ([Try it with Wikipedia](README.md#try-it)). Of the MCP servers tested
through ssoxy, only SonarSource's needs it.

### CSRF tokens

Sites protect writes made with a session cookie against cross-site requests with a token that
their own pages send, and they refuse a write without it. ssoxy adds it to writes (every method
but `GET`, `HEAD` and `OPTIONS`) as those pages do:

- A token cookie copied into a header: the site's `XSRF-TOKEN` cookie into `X-XSRF-TOKEN`
  ([Angular](https://angular.dev/best-practices/security), SonarQube,
  Laravel) and Django's `csrftoken` into `X-CSRFToken`
  ([Django](https://docs.djangoproject.com/en/stable/howto/csrf/#using-csrf-protection-with-ajax)).
  ssoxy copies it from the cookies the request carries anyway, and never replaces a header the
  command set itself.
- A token tied to the session: when a write gets a `403`, ssoxy asks the site for Jenkins'
  crumb (`/crumbIssuer/api/json`,
  [Jenkins](https://www.jenkins.io/doc/book/security/csrf-protection/#working-with-scripted-clients))
  or TeamCity's token (`/authenticationTest.html?csrf`,
  [TeamCity](https://www.jetbrains.com/help/teamcity/csrf-protection.html)) with your session.
  It looks for them at the site's root and under the first two directories of the request's path.
  Unless the write already carried that token, ssoxy retries it once with it, and it sends the
  token with every later write. When the site answers that it has neither (a `404`, or a page
  that is no token), ssoxy asks again only after it reads your session from the browser again,
  which it does after a refusal that may mean you are logged out, such as a `401` or a `403` page.
  An issuer that can't answer (an error status, a redirect, or a body cut short) is asked again
  on every refused write.

The tokens go only to the site that issued them, and the command never sees them. This gives the
command nothing new: it could fetch the same crumb through the proxy itself, as mcp-jenkins does. A
web page still cannot make the proxy write for it with the session: at `{url}` and
`http://ssoxy.invalid`, the checks above refuse its requests; a request that a browser using
`{proxy}` sends to the site's own `http://` URL or another host may reach it, but without the
session and without tokens; and inside the tunnel, another site's write goes without the session and
without tokens.

### Leaking cookie values

- Cookie values never go to disk, logs or error messages. The `Debug` output of the
  `Cookie` type leaves the value out, and logs name cookies only. The one copy on disk is the
  moment a Firefox read copies Firefox's own database (see [Firefox](#firefox)).
- The cookie jar lives in memory for one run. Apart from the extension method's setup
  ([below](#the-extension-method)), shims, the config file and `ssoxy web`'s own files, the only
  files `run` and `mcp` write are in the OS cache directory: a timestamp per site, used to open the login page once, and empty lock files, one per
  site for its sign-in dialog and `screen.lock` for the capture method. The overlay's endpoint
  ([below](#the-overlay)) is a named pipe on Windows and a socket in your runtime directory
  elsewhere, not a file with content.
- `shim add` saves the `run` line as a site in the config file, `~/.config/ssoxy/config.jsonc`
  ([ADR 0015](docs/adr/0015-config-file.md)), and puts a link, hard link or copy of ssoxy in a shim
  directory under the local data directory, where `binaries.json` and a lock file record which
  binary each shim runs ([ADR 0012](docs/adr/0012-cli-shims.md)). The file holds `--env` values as
  you typed them and often sits in a dotfiles repository, so keep secrets out of it: the command
  still reads its own from your environment or its config. ssoxy writes the file only when `shim
  add` or `shim remove` changes it, and writes through a link to the file it points to; on Linux
  and macOS it follows only links that you or root own, at every step of the path, and doesn't
  write a file another user owns, as under `sudo`. A site's `command` must name its program by
  a name on `PATH`, a full path or a path under `~/`: a relative path such as `bin/tool` is refused,
  since a shim called in a checkout would hand the token to that checkout's `bin/tool`. You put
  the shim directory ahead of the real program on `PATH`, and a shim left behind by an upgrade
  starts the binary `binaries.json` names, so a program running as you can choose what a shim runs
  by changing either file, as it could already by changing your `PATH`.
- The overlay card names the site and, for the capture method, the cookie names, never values. It
  is drawn by ssoxy itself, not by the desktop's notification service, so no notification center
  keeps it after it leaves the screen. Dialogs name the site, the login page and the browser.
- ssoxy keeps the site's `Set-Cookie` headers in its jar and removes them from the
  responses the command sees, so a rotated session cookie never reaches the command.
- The proxy refuses `TRACE` and `TRACK` with `405`, since a server that answers them echoes the
  request back, `Cookie` header included
  ([Apache httpd does unless `TraceEnable` is off](https://httpd.apache.org/docs/2.4/mod/core.html#traceenable)).
  A page of the site that prints the headers it got, as a debug page may, shows the command the
  same, and ssoxy can't tell that one apart.

### Taking the screen

The capture method types into your browser. Before it does, ssoxy asks in a dialog and
goes ahead only on "Use the screen"; Not now, closing the dialog or no answer within a minute leaves
the screen alone ([ADR 0011](docs/adr/0011-dialogs.md)). Not now is the default button, so a key
pressed while the dialog appears does not agree to it. One ssoxy process drives the screen at a
time, through a lock file in the OS cache directory. A program running as you can still answer the
dialog, or take that lock and hold the capture back, as it could already type into your
browser itself. Where no dialog can show, or with `--ask never`, ssoxy takes the screen after a
5-second heads-up card.

While it types, ssoxy watches the keyboard and mouse so it can stop when you use them: a low-level
keyboard and mouse hook on Windows, an event tap on macOS. It looks only at what kind of event came
(a key or button pressed, a scroll, a move) and whether ssoxy sent it, never at which key, and keeps
nothing. The watch starts with ssoxy's first key and ends with the capture. On macOS the tap needs no
permission beyond the Accessibility one ssoxy already uses to type.

### The overlay

The overlay card (`ssoxy overlay`, [ADR 0057](docs/adr/0057-overlay.md)) is one process per user that
draws what ssoxy waits for. Its buttons are five fixed ones that only report a click back to the
ssoxy process that showed the card. One approves something, **Allow**, which makes that process add
the host on the card to `allow` ([ADR 0095](docs/adr/0095-allow-from-the-card.md)): it takes a
pointer click only, and none in the first second after its card appears or moves. An agent that
controls your screen could still press it, as it could in ssoxy's own dialog. The extension's permission is granted only in its popup. A program running as you can
connect to the overlay and show a card, as it could already show its own window; a click on it goes
to that program, not to ssoxy.

- The endpoint is a named pipe (Windows) whose ACL names only your account, refuses remote clients
  and is created with `FILE_FLAG_FIRST_PIPE_INSTANCE`, so no other user can take its name before it;
  elsewhere a socket in a directory only you can open, whose peer's user is checked on both ends.
- The messages are lines of JSON of at most 4 KiB, 8 cards per connection and 16 connections, and
  a client that sends faster than 50 messages a second or sends nonsense is hung up on.
- Text from outside is cleaned before it is drawn: control, bidirectional and zero-width characters
  are shown escaped, and it is cut. A card holds words and a phase, never a cookie, a query or page
  content.

### The clipboard, for the capture method

On Windows and macOS, the capture method reads what the browser copies: DevTools' "Copy as cURL"
command, which holds the session cookies.
The browser writes that copy, not ssoxy, so ssoxy cannot mark it the way a password manager marks a
password. Chrome marks only password and incognito copies that way. On Linux it doesn't use the
clipboard ([below](#the-capture-method-on-linux-wayland)). What ssoxy does:

- It reads the copy as soon as it lands and clears the clipboard right after, even when the read
  fails. Whatever you had copied before is gone.
- On Windows it then asks clipboard history (Win+V) to delete that copy, if history is on.
  History reads the clipboard about a quarter of a second after it changes, sooner right after
  another change, so it often never sees ssoxy's copy, which ssoxy usually clears within a tenth
  of a second. A copy ssoxy has to take again stays longer: a DevTools command copied before its
  cookies showed, about a second. ssoxy prints a warning when it cannot confirm that history kept no copy: an entry history would not delete, a
  new entry it cannot read or match to a copy (even one you copied yourself meanwhile, which it
  leaves alone), a failed request, or no answer. Measured on a Windows 11 desktop with a
  clipboard-only probe. The Windows end-to-end tests drive Chrome in a VM with history on: they
  first check that history records a test copy, then fail if ssoxy warns or if history lists an
  entry added during a run.
- On Windows the capture method refuses to run while "Automatically sync text that I copy" is on for the
  cloud clipboard: Windows would upload the session cookies the moment DevTools copies them.
- Its own placeholder writes are marked to stay out of clipboard history, the cloud clipboard and
  clipboard managers.

What can still see the copy during the moment it sits on the clipboard:

- Any program watching the clipboard, which is already running as you.
- On macOS, Universal Clipboard (your nearby Apple devices) and clipboard managers or history. macOS
  offers no way to delete an entry from them afterwards.

### Transport

ssoxy has the operating system check the site's TLS certificate (rustls with
[rustls-platform-verifier](https://github.com/rustls/rustls-platform-verifier): the Windows and
macOS certificate APIs, or the system CA bundle on Linux), so a corporate TLS-inspection proxy
that installs its own CA keeps working. It honours `HTTPS_PROXY` and `NO_PROXY`, and the proxy set
in Windows Settings or macOS System Settings;
[company machines](https://ssoxy.felipecrs.com/guides/company-machines/#proxies-and-tls-inspection) lists what it doesn't
support.

## Windows App-Bound Encryption

Chrome 127 and later, and Edge, encrypt cookies on Windows with a key that only the browser's
elevation service unwraps
([Google](https://security.googleblog.com/2024/07/improving-security-of-chrome-cookies-on.html)).
`rookie-cookies` gets that key by starting a browser of its own and injecting code into it that
calls the elevation service. That runs as the user, without elevation, but infostealers do the
same and security products flag it: Microsoft Defender has quarantined the library's Python module
([rookie-cookies#82](https://github.com/teng-lin/rookie-cookies/pull/82)).

ssoxy builds `rookie-cookies` without its `appbound` feature, so no ssoxy binary contains that code
([ADR 0025](docs/adr/0025-consolidate-the-methods.md)). Use the extension method for those browsers.
What Microsoft Defender did with the release build is in
[company machines](https://ssoxy.felipecrs.com/guides/company-machines/#app-bound-encryption).

## The extension method

The extension method gets the cookies from a companion extension in the running browser
([ADR 0002](docs/adr/0002-browser-extension.md)). Its setup leaves more on the machine than the
other methods:

- `ssoxy setup --browser <browser>` has the browser add the extension from the Chrome Web Store or
  Edge Add-ons with an external extension entry that names the extension's ID and the store's
  update URL: on Windows an `HKCU\Software\Google\Chrome\Extensions\<ID>` key, which Brave and
  Chromium read too (`HKCU\Software\Microsoft\Edge\Extensions\<ID>` for Edge; Brave Origin should read Chrome's, by the same code, which was not run), and on macOS and Linux an `<ID>.json`
  file in the `External Extensions` folder of the browser's user data folder
  ([HKCU](https://github.com/chromium/chromium/blob/6dcee9f78a4a777d0e9db3db3a66fb9c3e20aa84/chrome/browser/extensions/external_registry_loader_win.cc#L89-L95), [user data folder](https://github.com/chromium/chromium/blob/6dcee9f78a4a777d0e9db3db3a66fb9c3e20aa84/chrome/common/chrome_paths.cc#L437-L445)). The browser keeps the
  extension in its profile. With `--unpacked`, `setup` writes the extension's
  files to `extension` in ssoxy's data folder instead (`%LOCALAPPDATA%\ssoxy\extension` on Windows,
  `~/.local/share/ssoxy/extension` on macOS and Linux, or `SSOXY_HOME`). It writes
  the native messaging host manifest to the
  browser's `NativeMessagingHosts` directory on macOS and Linux, and on Windows to
  `hosts\<browser>` in the data folder (`%LOCALAPPDATA%\ssoxy\hosts\<browser>`) with an
  `HKCU\Software\<vendor>\NativeMessagingHosts\io.github.felipecrs.ssoxy`
  key that points to it. `ssoxy uninstall` removes them, the entry too, so the browser
  removes the extension the next time it starts, and the folders `setup`
  made for them once they are empty. It leaves the empty `ssoxy` folder, and on macOS and Linux
  a browser vendor's folder such as `BraveSoftware` when `setup` had to create it. On Linux, when
  a browser's Flathub Flatpak is installed, `setup` also writes the manifest to its
  `~/.var/app/<app ID>/config/<profile>/NativeMessagingHosts`. `--dry-run` on either lists
  every file and registry value instead of changing one.
- `ssoxy setup --system --browser <browser>`, run as an administrator, registers the host for every user:
  the manifest goes to `C:\Program Files\ssoxy\<browser>\NativeMessagingHosts` with an
  `HKLM\SOFTWARE\<vendor>\NativeMessagingHosts\io.github.felipecrs.ssoxy` key on Windows, to
  `/Library/Google/Chrome`, `/Library/Microsoft/Edge` or `/Library/Application Support/Chromium`
  on macOS, and to `/etc/opt/chrome`, `/etc/opt/edge` or `/etc/chromium` on Linux, where Brave and Brave Origin
  read Chrome's folder. On macOS and Linux the manifest is 0644 and the folders `setup`
  creates are 0755. Every user's browser then starts the program the manifest names, so that
  program has to be somewhere only administrators can change; `setup --system` warns when it
  isn't ([company machines](https://ssoxy.felipecrs.com/guides/company-machines/#a-machine-wide-native-messaging-host)).
- While the browser runs with the extension, the host listens on a Unix socket in a 0700
  `ssoxy-extension` directory under `/run/user/<uid>` or the cache directory, or on a named pipe
  whose ACL names only the current user. Before it sends anything, `run` checks that the host on
  the socket runs as the current user, or that the pipe belongs to them. A snap browser's host
  listens in the snap's runtime folder, `/run/user/<uid>/snap.<snap>`, and a Flatpak browser's in
  `/run/user/<uid>/.flatpak/<app ID>/xdg-run`. `run` looks only in those of the browsers ssoxy
  supports (the `chromium` and `brave` snaps, and the `com.google.Chrome`, `com.microsoft.Edge`,
  `com.brave.Browser` and `org.chromium.Chromium` Flatpaks): any other snap or Flatpak app runs as
  the same user, so it could listen in its own folder and pass the same-user check.
- On Windows the host changes another process's priority. While a page is read, it raises the
  processes that the browser which started it holds in the background (idle class with EcoQoS) to
  the normal class, and puts them back when no read is left. A host that is killed, or panics,
  mid-read can't put them back: they stay at the normal class until the browser changes them or
  they exit. It opens only that browser's child
  processes, with the right to query them and set their priority, not to read or write their memory,
  and raises only those that run the browser's own executable.
  This covers your other background tabs too, for those seconds
  ([ADR 0100](docs/adr/0100-raise-background-tabs-while-reading.md)).
- When `ssoxy web` asks for a site the extension isn't allowed on, the extension keeps the site's name
  (never an address) in the browser's session storage for a day, in memory only, so the popup can
  list it under "Requested by ssoxy" with one click to allow it ([ADR 0049](docs/adr/0049-wait-for-the-allow.md)).
  Any process of the same user that can run `ssoxy` can add a name to that list, and nothing is
  allowed until the user clicks: the list is how an agent asks, never how it gets in. The same
  process can also make the extension show a badge and, when dialogs are on (`--ask` is not
  `never`, no `CI` unless `--ask always`, no `SSOXY_NO_OPEN`, and no `--no-open` for `run`), open its popup on that list, at
  most once every five minutes until the user allows a site
  ([ADR 0061](docs/adr/0061-open-the-popup-for-the-allow.md)). The browser opens it only in its
  active window, and the process can ask the extension to bring that window to the front first, at
  most once every five minutes whatever the user allows or the browser refuses
  ([ADR 0103](docs/adr/0103-two-clicks-to-allow.md)). So the browser can take the focus while the
  user types in another app. The popup takes no click or key for its first 700 ms, shows only host
  names the process chose, and the user's click and the browser's own prompt still grant the site.
- The host gives the cookies of the sites allowed in the extension's popup to any process of the
  same user that connects. On Windows that goes around App-Bound Encryption
  ([above](#windows-app-bound-encryption)) for those sites. On Linux and macOS such a process can
  already read the cookie database.
- The browser runs the extension from that folder, which the user can write to, and the `key` in
  its manifest, which fixes the extension's ID, is public. So a process of the same user can
  rewrite the extension and keep the ID that the host manifest trusts, as with any extension
  loaded unpacked; ssoxy only picks the folder. Chrome skips its permission-increase check for
  unpacked extensions, the check that disables a store extension and asks the user when an update
  wants more access
  ([source](https://github.com/chromium/chromium/blob/1bdb8478ca6d49a03c8fb7f8e06d6eb642ccbbad/chrome/browser/extensions/chrome_extension_registrar_delegate.cc)),
  so a rewrite that widens the extension's host access is not flagged. Whether Chrome then grants
  that access when it next starts has not been tested: an extension loaded through the DevTools
  protocol, as the tests load it, does not survive a restart. If it does, on Windows a program
  running as the user could get past App-Bound Encryption for every site, and keep that access
  across restarts. Chrome 137 removed `--load-extension` from branded builds because unwanted
  software commonly used it to load extensions
  ([announcement](https://groups.google.com/a/chromium.org/g/chromium-extensions/c/1-g8EFx2BBY/m/S0ET5wPjCAAJ)).
  This applies to the extension loaded unpacked with `setup --unpacked`. From the store, the
  extension's files sit in the browser's profile, which the user can write to as well, but Google
  Chrome checks a Chrome Web Store extension's files against hashes the store signed and turns
  the extension off when they differ
  ([source](https://chromium.googlesource.com/chromium/src/+/main/chrome/browser/extensions/chrome_content_verifier_delegate.cc)).
  Builds without Google's branding, such as Brave, Brave Origin and Chromium, leave that check off unless a
  field trial turns it on, and Edge records its own store's extensions as not from the Chrome Web
  Store, so the check doesn't cover them (Edge's own checks, if any, are untested). The host
  accepts the unpacked ID in every case, so a same-user process that gets an unpacked copy loaded
  still reaches it.
- From the store, the extension updates itself: the browser installs each version the store
  publishes, and asks the user only when one wants more permissions. So whoever controls the
  Chrome Web Store or Edge Add-ons account, or the CI credentials that publish to them, can ship
  code that reads the allowed sites' cookies to every user, without a new ssoxy release. Both
  accounts should use 2-Step Verification, which the Chrome Web Store requires. The publish jobs
  run only from release tags, which only the maintainer can push (each store's GitHub environment
  admits only `v*.*.*` tags, and a ruleset guards the tags), and the Chrome Web Store job holds no
  key: Google admits it through Workload Identity Federation only for this repository's release
  tags. Edge Add-ons takes only an API key, kept in its environment
  ([web-store.md](docs/web-store.md#publishing-from-ci)).

## Firefox

Firefox keeps its cookies unencrypted in the profile: the persistent ones in `cookies.sqlite`, the
session-only ones in its session store (`sessionstore-backups/recovery.jsonlz4`, compressed JSON).
Any program running as you can read both, with no key, no prompt and no elevation, on every OS,
whether ssoxy is installed or not. So `--method cookies --browser firefox` unlocks nothing: no
Keychain prompt on macOS, no secret service on Linux, no App-Bound Encryption on Windows. What
protects these cookies at rest is your OS account and disk encryption. Firefox's Primary Password
protects saved logins, not cookies.

The session store also outlives the session. After Firefox quits, it still holds the session-only
cookies, which Firefox drops at its next start unless it restores the previous session, and ssoxy
keeps sending them until Firefox rewrites the store.

To read the database while Firefox writes to it, `rookie-cookies` copies `cookies.sqlite` and its
write-ahead log into a new directory in the OS temp directory, reads the copy and deletes it
([source](https://github.com/teng-lin/rookie-cookies/blob/v0.6.0/rookie-rs/src/common/sqlite.rs#L156-L174)).
The directory is private to you: mode `0700` on Linux and macOS
([source](https://github.com/teng-lin/rookie-cookies/blob/v0.6.0/rookie-rs/src/utils.rs#L51-L59)),
and inside your own temp folder on Windows. If ssoxy is killed during the read, the copy stays
there until the temp directory is cleaned.

## macOS Keychain prompts

On macOS, Chromium keeps the key it encrypts local data with in the login Keychain ("Chrome Safe
Storage" and similar,
[source](https://chromium.googlesource.com/chromium/src/+/28a71edc225a650a481dee1bf5c48ce055c72360/components/os_crypt/common/keychain_password_mac.mm#35)).
The same key protects cookies, saved passwords
([source](https://chromium.googlesource.com/chromium/src/+/28a71edc225a650a481dee1bf5c48ce055c72360/components/password_manager/core/browser/password_store/login_database.cc#1093))
and saved card numbers
([source](https://chromium.googlesource.com/chromium/src/+/28a71edc225a650a481dee1bf5c48ce055c72360/components/autofill/core/browser/webdata/payments/payments_autofill_table.cc#254)).
`rookie-cookies` reads it by running `/usr/bin/security`
([source](https://github.com/teng-lin/rookie-cookies/blob/v0.6.0/rookie-rs/src/macos/mod.rs#L38-L47)),
so the prompt asks whether `security` may use the item, not ssoxy. On current macOS it also asks
for your login password
([report](https://github.com/nicobailon/pi-web-access/issues/9)).

- Allow grants that one run of `security`. macOS asks again the next time ssoxy reads the key: at
  startup, and after an authentication failure (see [How it works](https://ssoxy.felipecrs.com/concepts/how-it-works/)).
- Always Allow adds `security`, an Apple tool, to the item's access list. ssoxy updates don't
  change that program, so the grant lasts. It also covers every other program that runs
  `security`: from then on, any process running as you can read the key without a prompt and
  decrypt the browser's cookies, saved passwords and card numbers with it.
- The prompt names `security`, never the program that ran it. Once you're used to typing your
  password into it for ssoxy, you can't tell when another program is asking.

Reading the key in-process through Security.framework would scope the grant to ssoxy, and a
Developer ID signature would then make it last across updates. Neither is done yet.

### Why signing alone doesn't fix it

Signing ssoxy differently changes nothing today, since ssoxy isn't the program asking. For an
in-process read, Always Allow records the program's designated requirement and a partition ID
([securityd](https://github.com/apple-oss-distributions/Security/blob/Security-61901.120.67/securityd/src/acl_keychain.cpp#L98-L120)),
and for items in the login keychain macOS checks both. The partition depends on how the code is
signed
([securityd](https://github.com/apple-oss-distributions/Security/blob/Security-61901.120.67/securityd/src/clientid.cpp#L187-L288)):

- Apple's own code gets `apple:`, or `apple-tool:` for `security`.
- Code signed with an Apple-issued certificate gets `teamid:` and the developer's team: Developer
  ID, Mac or Apple Development, Mac distribution, Mac App Store and TestFlight signatures. The team
  stays the same from one release to the next, so the grant survives updates.
- Ad-hoc and self-signed code, and anything else macOS can't classify, gets `cdhash:` and the hash
  of that one build, so macOS asks again for the next build.

A test on a macOS 26 runner showed this: two builds signed with the same self-signed certificate
had the same designated requirement, yet the second was refused an item that Always Allow had
opened to the first ([run](https://github.com/felipecrs/ssoxy/actions/runs/46919117453)).
Of the Apple-issued certificates, only Developer ID may sign software distributed outside the Mac
App Store
([ADR 0001](docs/adr/0001-process-model.md#counterpoints-checked-before-deciding) has the terms).

## The capture method on Linux (Wayland)

The capture method on Linux types through the desktop's RemoteDesktop portal and reads the browser
over the accessibility bus (AT-SPI). See
[ADR 0009](docs/adr/0009-wayland-screen-methods.md).

- The desktop asks before ssoxy may type, in its own dialog, and ssoxy asks for the keyboard only,
  never the pointer or the screen. ssoxy never answers or hides that dialog.
- To skip the dialog on later runs, ssoxy keeps the portal's restore token in
  `state/ssoxy.remote-desktop-token` in ssoxy's data folder (`~/.local/share/ssoxy`, or
  `SSOXY_HOME`), readable by your user only. A program running as you that reads that file can start a keyboard
  session without the dialog, as the desktop's "remember" option intends. Delete the file to be
  asked again.
- ssoxy checks over AT-SPI that the browser's window is the active window before every burst of
  keys, and stops if it is not. Its keys are F12 (DevTools), Shift+F5 (reload), Down and Return in
  the Network log, and the text "Show Network" in DevTools' command menu. A burst is sent whole: if
  focus moves while "Show Network" is being typed, the rest of it goes to the window that took the
  focus. Return is pressed only once the menu has that command selected.
- Nothing goes through the clipboard on Linux: the capture method reads the request's `Cookie` header
  from DevTools' Headers pane over AT-SPI, so no clipboard history or manager (such as KDE's
  Klipper, on by default) ever sees the session. While DevTools shows that header, any program of
  yours reading the browser over AT-SPI could read it too, as it could read the page.
- Attach mode needs the browser to have started with accessibility on. On a desktop with
  accessibility on, any program of yours can read other applications' windows over AT-SPI, as a
  screen reader does; ssoxy does not turn it on for you. Launch mode turns it on for the browser it
  starts only.

## Release integrity

Each release publishes a signed [packslip](https://packslip.dev), `packslip.sigstore.json`: a
manifest of its archives with their digests and platforms, signed keylessly by this repository's release workflow and logged in Sigstore's Rekor.
mise's packslip backend, the install path the README gives, verifies it against this repository and
checks the download's digest before it unpacks anything, so a replaced archive fails the install
whatever `SHA256SUMS` says. It also remembers the repository it first installed from, by its ID
(1475058242, in `mise packslip pins --json`), and refuses a later release signed elsewhere; run
`mise lock` and commit `mise.lock` to carry that to other machines.

With the packslip CLI you can check a download by hand. `--pin` makes it refuse a manifest signed by
any other repository, including one that takes this repository's name later, as long as you keep
your own copy of the fingerprint. `ps1_5cehwyp2ie72heizvy5yvxdo2i` is this repository's:

```sh
packslip verify packslip.sigstore.json \
  --pin ps1_5cehwyp2ie72heizvy5yvxdo2i \
  --artifact ssoxy-x86_64-unknown-linux-gnu.tar.gz
```

Then check that its `ok:` line names `github.com/felipecrs/ssoxy` and the version you meant.

Each archive on GitHub also carries a build-provenance attestation: a Sigstore keyless record,
signed through GitHub's OIDC identity with no private key to guard, that ties the exact archive to
the workflow run and the commit that built it. Verify a download before you trust it:

```sh
gh attestation verify ssoxy-x86_64-unknown-linux-gnu.tar.gz -R felipecrs/ssoxy
```

Every release also publishes `SHA256SUMS` with each archive's digest.

Platform code-signing is a documented later option: it needs paid certificates ssoxy does not have,
and the packslip, attestations and checksums above already cover integrity.

- macOS: the binaries are ad-hoc signed only. Neither that nor a self-signed certificate helps with
  the Keychain prompt ([above](#why-signing-alone-doesnt-fix-it)), and Gatekeeper rejects both
  ([test run](https://github.com/felipecrs/ssoxy/actions/runs/46919117453)). Signing with a
  Developer ID and notarizing would clear the Gatekeeper warning. It needs a $99/year Apple Developer
  membership; the fee waiver covers nonprofit, accredited-education and government entities only,
  with no individual or student path. Notarization matters little for the mise install path: a
  binary fetched by a CLI package manager carries no Gatekeeper quarantine flag, so Gatekeeper does
  not prompt. It mainly helps someone who downloads a binary from the Releases page in a browser.
- Windows: the binaries are not Authenticode-signed, so SmartScreen may warn when a binary downloaded
  in a browser is first run. Azure Artifact Signing (about $10/month, CI-friendly, no hardware token)
  is the lightest option, but individual sign-up is limited to the US and Canada. SignPath Foundation
  signs open source for free but excludes security and privacy-circumvention tools, which a
  cookie-replay tool like this may be judged to be. A traditional OV or EV certificate otherwise,
  which now needs a hardware token or a cloud HSM.

## Serving over HTTP

`ssoxy mcp --port` gives a remote MCP server an address on loopback, `http://127.0.0.1:<port>/mcp`, for MCP
hosts that connect to a URL instead of starting a command. ssoxy is that endpoint's OAuth
authorization server: a host gets a token by sending the user through ssoxy's sign-in page, and
only requests with a token go through to the site ([ADR 0014](docs/adr/0014-serve-over-http.md)).

There is no per-run secret here: the host starts no command that ssoxy could hand one to. Every
connection is checked instead, before ssoxy reads anything from it, and one that isn't from a
program of the user who runs it is closed:

- Windows: the system's TCP table names the process at the other end, and its token's user SID
  must be the user's. A process ssoxy cannot open counts as another user's.
- Linux: `/proc/net/tcp` (or `tcp6`) gives the uid that owns the other end.
- macOS: `lsof`, limited to the user's own processes, must list the other end.

The other end is looked up by its whole address, and must be on `127.0.0.1`, where it listens.
Another user's socket on `127.0.0.2` can take the port of one of the user's own connections, and a
lookup by port alone took it for the user's. A connection that crosses between WSL and Windows is
refused too, since ssoxy can't tell which program is at the other end, and the log says so.

A secret in the URL would not do: hosts put the URL in the `resource` of the authorization request,
the browser is started with that request on its command line, and on Linux other users can read
any process's command line.

Against web pages, `Host` must be `127.0.0.1:<port>` or `localhost:<port>`, as for the proxy, and
`/mcp`, `/token` and `/register` refuse any request with an `Origin`. Unlike the proxy, they don't
look at `Sec-Fetch-Site`: a page's request without `Origin` is a plain GET, which gets a 401 or a
404 there. The sign-in page's form and its button that opens the login page only take a post with
ssoxy's own `Origin`, never `null`, or, from a browser that sends no `Origin`, with
`Sec-Fetch-Site: same-origin`, which no page can set. The page asks for its `Origin` with
`Referrer-Policy: same-origin` (with `no-referrer`, Chromium sends `null`). The page has a content
security policy with a nonce for its one script and cannot be framed.

Any program of the same user can still get a token, consent included: the form's `Origin` check
stops web pages, and a local program sets the header it likes. That gives it nothing it couldn't
take from the browser's cookie store directly.

The page names the client as the host of its metadata document describes it, or says that a
registered client's name is the client's own word: anyone may register any name. Errors in an
authorization request are shown on a page and never sent to the redirect URI, since anyone can make
up a registered `client_id` with any redirect URI. Only Deny, the user's own click, sends the user
back with an error.

Codes are single-use, live 60 seconds and need PKCE with `S256`. Access tokens are 256 random bits
and live an hour. Refresh tokens are used once and expire after 30 days unused. So that hosts stay
signed in when it restarts, it keeps the tokens' SHA-256 hashes, with when they expire and which
client has them, in `<origin>.serve-<port>.json` in the `state` folder of ssoxy's data folder
(`SSOXY_HOME` moves it, as the tests do).
The file can't be used to connect, since a hash doesn't give back its token. On macOS and
Linux it is readable only by the user; on Windows the cache folder already is. Deleting it signs
every host out. Codes and sign-in pages are kept in memory only.
Registering is open to any program that may connect, and the `client_id` it returns is the
registration itself (the client's name and redirect URIs), so nothing is stored for it. While the
session is out at the site, refresh tokens are refused, so the host sends the user to sign in again.
For a host that names itself with a client metadata document, ssoxy fetches that `https` URL only
from a public address. A name that resolves here to loopback, a private network or another
special-use address is refused before any connection, and the fetch goes to the addresses checked;
through a proxy, the proxy resolves the name. The fetch follows no redirects and stops after 10
seconds or 5 KB. ssoxy keeps a document as long as its `max-age` says (at most a day, an hour
without one), 64 documents at most, and refuses one it couldn't fetch for a minute before trying
again. A `client_id` is at most 4096 bytes, and 64 sign-in pages at most are open at once.

`mcp` serves the same sign-in page from its proxy, at `/.ssoxy/sign-in?id=<random>`, for hosts that
open it through MCP's URL elicitation. The secret doesn't apply there, since the browser opens the
page, so the page gets the HTTP endpoint's checks instead: `Host` must be the proxy's address, the id must
match, only a program of the same user can connect, the button takes a post only as the
HTTP endpoint's form does (the page's own `Origin`, or none and `Sec-Fetch-Site: same-origin`), and the session
check refuses other sites' pages (`Sec-Fetch-Site`). The page tells nothing but whether ssoxy has
the session, and has no form: the host gets nothing from it. The bridge passes on only a sign-in
page on the proxy's own address, so a server's error can't send the host elsewhere. It marks the
tool calls, prompt and resource reads of a host that opens such pages with the header
`ssoxy-sign-in`, which the proxy removes before the site; for those, ssoxy opens and notifies
nothing.

## `ssoxy web`

`ssoxy web` loads pages either in the user's browser, through the extension, or in its own
headless browser, as the config's `method` says, and never switches between them. Its own browser
starts on a new, private temporary profile that ssoxy deletes when it exits, on Ctrl-C and on
SIGTERM, and talks to ssoxy only over the DevTools pipe, so no other program can connect to it. A
run that is killed can't delete its profile: the next run does, for any profile whose lock file no
live process holds. ssoxy copies the user's cookies into it only for a host in `allow`, or one
the user let in for one call, whatever a catalog entry claims, and only after that host showed a
sign-in page or, under `cookies`, answered 401 or 403. They go away with the profile; a host let in
once has them deleted when its call ends, or the whole profile when that fails (else the call
fails). ssoxy's own browser opens no window. Under `capture`,
each copy is a capture: it asks for the user's screen and shows their browser with DevTools for a
few seconds, as the capture method does.

ssoxy's own browser and quiet client load an address of this machine or its network only for a host
in `allow` (or one let in for the call, or an action the user confirmed): the address written and
those the name resolves to, for the page, each redirect hop and each frame
([ADR 0094](docs/adr/0094-pages-that-need-no-session-never-ask.md)). The browser resolves the name
again, so a name that answers differently the second time gets through, and what a loaded page then
fetches is not checked.

ssoxy's own browser saves no download, so a page leaves no file on the user's disk.

A page on any other host loads without ssoxy copying the user's session into it: in a private
browser context with no cookies in ssoxy's own browser, or, under the extension, in a background
tab of the user's browser, which holds whatever session the browser has for that host. A tab there
on a host in neither `allow` nor the catalog stays on its own site: a redirect to another one ends
the load.

For the pages the user's browser loads under the extension, `allow` is not required
([#225](https://github.com/felipecrs/ssoxy/issues/225), ADR 0030, ADR 0040): the extension reads
only a site the user allowed in it, a gate only the user can open, from a click in the extension's
popup. That permission is the one gate there, `limits` still narrows what may be done with the
session, and requiring `allow` as well would ask the user twice for one site. Where ssoxy makes the
request itself (`download`) or starts its own browser (`screenshot`, `web.render`), it gives the
session only to a host in `allow`, under the extension too.

When the user answers "Always allow" to `ssoxy web`'s question about a host, ssoxy writes that host
into `allow`. Only the MCP host's form, or your click on ssoxy's card, answers it: no tool argument
can add a host.

Under the extension, a page on a site the user hasn't allowed in it first loads in ssoxy's quiet
client with no session at all (ADR 0066), so that an agent can read the public web without a click
per site. That client sends no cookie to any host, and refuses the ranges reserved for this machine
and private networks: an address of the loopback, a private range, link-local (where cloud metadata
services listen) or carrier-grade NAT fails the load, whether it is in the URL, in a redirect, or
what a name resolves to as the client connects (a name that resolves there only on a second look
gets no connection). The guard is by range: it does not know the machine's own global IPv6
addresses, a LAN device's, or a hairpin through the router to the public IPv4 address, and a
service that listens there is reachable. The page is the answer only when the site served it
(2xx), it is a web page that shows text and asks for no password, and no mark takes it for a check,
a sign-in or a block; anything else waits for the user's click, as before. What an agent can read
this way is what any visitor reads from the internet: none of the user's session. The click stays
the gate for the session. It was also the user's say in which hosts an agent contacts from their
machine; a session-less request to any public host, with any path and query, needs none now, as
under `cookies` and `capture`.

While the user's browser isn't running, or its extension gives a read no answer, a page on a site
they did allow is read this way too, and `download` requests a file of one with no cookie, from a
public address only ([ADR 0106](docs/adr/0106-public-pages-load-without-the-browser.md)).
ssoxy then makes that request itself: it sends the address, with any token its path or query holds,
and no cookie.

A page that needs its scripts, `https` only, loads in ssoxy's own browser, in a private context with
no cookies ([ADR 0094](docs/adr/0094-pages-that-need-no-session-never-ask.md)). Unlike the quiet
client, that runs the site's code. All of that browser's connections go through a proxy inside ssoxy
that resolves names itself and connects only to public addresses, by the same ranges, WebRTC sends
no UDP past it, and a browser that isn't using it loads nothing.

A PDF is downloaded by the quiet client, never in a tab: with no session under the extension, and
as a page is under `cookies` and `capture`. Its text comes from a library that parses the file in a
child process (`ssoxy pdf-text`) with limits on size, time and, on Windows and Linux, memory, so
that a file made to crash or exhaust the parser ends only that process
([ADR 0098](docs/adr/0098-pdf-text.md)). The process runs as your user with no sandbox: a flaw in
the library that runs code would run it there. The text is content a page wrote, like any other.

`download` writes a file that ssoxy requested itself, never through the browser
([ADR 0099](docs/adr/0099-download.md)). The user's cookies go only to a host in `allow` (under the
extension, one they also allowed there) and stop at the first host outside it, or at a redirect
from https to http; a request without them reaches public addresses only. So an agent can have any
file that the session opens on an allowed site written where it can read it, as `request` already
shows it any response. The name is cleaned. The server chooses it only in ssoxy's own folder: else
it is the end of the address typed, so no server can plant a `CLAUDE.md` or a `Makefile` in the
current folder or one named with `--output`. Nothing is written over, opened or run, the size
stops at 1 GiB, and on Windows the file is marked as from the internet. Its content is untrusted, as
a page's is.

Pages of a site the user's own browser would have to open (`"browser": "user"`), an action's pages
and a site whose entry says its results need the user signed in (`"sign_in": true`) never load
without the session. The quiet client also follows the redirects of an address whose tab the
extension closed without saying where it went, to name the target (ADR 0066, amended): with no
cookie, reading no page, with the path and query the agent gave, also for a page a site's entry
reads with the session, never for a `"browser": "user"` site or an action's page, and never into
such a site. `web.quiet: false` turns it all off.

## The allow list

`allow` in the config file is the one answer to "may this site use my session" for `run`,
`mcp <url>`, `request`, `cookies`, the API tools of `ssoxy mcp`, and `ssoxy web` in
its own browser, whichever method reads the session
([ADR 0040](docs/adr/0040-one-allow-list.md)). A host outside it fails with `site_not_allowed`
before ssoxy reads a cookie. A site's own catalog entry or config entry can't put its host there.

What stops an agent from widening it, and what doesn't:

- An action's `origins`, like a catalog entry's `session`, don't give ssoxy your session: an
  action's list copies it in ssoxy's own browser only for a host in `allow`, and a run copies it
  only after you confirmed the run, whose plan names the sites.
- No MCP tool writes `allow` without the user's yes, and no tool argument is a yes. It is written
  after their answer to the question a web tool asks in their MCP host ("Always allow"), or to the
  one `request_access` asks there or, when the host can't ask, in ssoxy's own dialog
  ([ADR 0093](docs/adr/0093-one-mcp-server.md)), or after their click on **Allow** on ssoxy's card
  ([ADR 0095](docs/adr/0095-allow-from-the-card.md)). `request_access` takes exact hosts only, up to 20,
  and its question names each one. Its answer is a required choice, so an MCP host that accepts
  by itself a form with nothing to fill in grants nothing. A "no" holds until the server
  restarts, so the agent can't keep asking. A decline within a second of the question is the
  host's own (a headless session), not a "no".
- No wildcard covers public suffixes (`*.com.br`, `*.github.io`, `*.kawasaki.jp`): `allow` refuses it
  and says the site's own domain to write (it can't see a suffix an explicit rule names under a
  domain, such as `s3.amazonaws.com`), and the extension never asks the browser for one and ignores
  one it has ([ADR 0047](docs/adr/0047-no-public-suffix-in-allow.md)). A browser extension older than
  0.11 still offers `*.com.br` in its popup; only the commands that read `allow` are safe from it.
- An agent with a shell can run `ssoxy allow add <host>`, or edit `config.jsonc`, as it can edit
  any file its account can write. ssoxy can't tell that agent from you: if an agent has a shell on
  your account, it has your browser's files too. Keep agents that must not use your sessions
  away from a shell, or run them as another user. `*` is never added by a command, but a hand
  edit can put it there, and `ssoxy allow list` says so when it is.
- `allow` is read when a command starts. A running `run` or `mcp` keeps the session it began
  with until it restarts, and a host removed from `allow` stays usable by the commands already
  running.

## Read-only hosts and paths

An allowed host gets your whole session, so an agent that follows injected text can do there
whatever you can. `limits` in the config file narrows a host to `GET` and `HEAD` (`read-only`), to
some `paths`, or both, with the `post` paths a read-only host still takes
([ADR 0092](docs/adr/0092-read-only-hosts-and-paths.md),
[configuration](https://ssoxy.felipecrs.com/reference/configuration/#limits)). ssoxy's proxy checks
each request that would carry your session, for `run`, shims, `mcp`, `request` and the API tools of
`ssoxy web`, whichever method reads it, and refuses with `not_permitted`. `ssoxy web` checks a
page load as a `GET` and runs no action on a narrowed host. No command writes `limits`.

What it doesn't cover:

- A `GET` that changes something. Read-only trusts the site.
- A `post` path lets through everything a `POST` there does: a GraphQL mutation, SQL that a
  Grafana data source runs, any tool of an MCP server.
- The pages `ssoxy web` loads run the site's own scripts, which can send any request with your
  session. A redirect can send a `GET` outside `paths` before the page is refused.
- ssoxy's own upkeep: the `GET` for a CSRF token and Grafana's session token rotation.
- Paths are matched as the URL is sent. A `..` behind `%2F`, `%5C`, a second encoding or `;` is
  refused, but a server that rewrites a path some other way is beyond ssoxy.
- An agent with a shell can edit `config.jsonc`, point `SSOXY_CONFIG` at a file of its own, or
  read your browser's files, as above.
- `limits` is read when a command starts, as `allow` is: restart a running `run` or `mcp --port`.
- An older ssoxy that shares the file skips `limits` with a warning and enforces nothing.

## Reporting a vulnerability

Open a private security advisory on the GitHub repository. There is no bug bounty.
