# ssoxy

Run a local tool with the session you are already logged in to in your browser.

ssoxy reads the cookies your browser would send to a site, starts a reverse proxy on
`127.0.0.1`, and runs your command against that proxy. Each request the command makes goes
to the real site with your browser session attached, so you need no API token and no
copied cookies.

It was built for MCP servers: tool servers for AI agents that call a web API behind a
browser login, such as single sign-on in front of an internal app or the app's own login
page, when no API token is available or allowed.

ssoxy gives the command the access you already have in your browser on this machine, and
nothing more. See [SECURITY.md](SECURITY.md).

## Quick start

ssoxy ships as one binary per method (see [Install](#install)). The cookie-database method,
`ssoxy-cookies`, is the friendly default. Install it with [mise](https://mise.jdx.dev):

```sh
mise use -g packslip:github.com/felipecrs/ssoxy/ssoxy-cookies
```

Name the site and the browser to read, then give the command after `--`. Two placeholders wire
the command to ssoxy: `{url}` where it takes the site's URL, and `{token}` in the variable it
reads its API token from:

```sh
ssoxy-cookies run https://app.example.org --mcp --browser chrome --env 'APP_TOKEN={token}' -- some-mcp-server --url '{url}'
```

When it starts, ssoxy:

1. reads the cookies Chrome would send to `https://app.example.org`, and prints which profile
   it used and the cookie names (never values);
2. starts a proxy on `http://127.0.0.1:<port>` and puts that URL in place of `{url}`, in the
   command's arguments and `--env` values;
3. puts a random token in `APP_TOKEN`, in place of `{token}`, and starts the command.

ssoxy changes nothing else in the command's arguments and environment, so the site's own URL there
would bypass the proxy.
`{url}` is the proxy's origin, with no path and no trailing slash: a site at
`https://example.org/grafana` is `'{url}/grafana'`. The placeholders need ssoxy 0.5.0 or later.

What the command prints names the site, not the proxy: in its stdout and stderr, ssoxy turns
`http://127.0.0.1:<port>` and `http://ssoxy.invalid` into `https://app.example.org`, JSON-escaped
and percent-encoded forms included, so a link that a CLI prints or an MCP server returns to an
agent works outside the run. On Linux and macOS, a command you run from your terminal gets a
terminal of its own, as under `ssh -t`. A Windows console gets the command's output as it is. With
`--mcp`, for a stdio MCP server, ssoxy also maps the site's URLs in what the host sends back to the
address the server was given, so its calls still go through ssoxy, unless it was given `{ca}` or
`HTTPS_PROXY={proxy}`: it then uses the site's own URLs through the tunnel (below). Without
`--mcp`, the command reads ssoxy's stdin itself. `--no-rewrite`, or a site's `"no-rewrite": true`,
turns all this off, for messages that count their bytes, such as a language server's. See
[ADR 0016](docs/adr/0016-show-the-sites-own-urls.md).

The command has to send that token on every request, the way it would send an API token:
as `Authorization: Bearer <token>`, as `Authorization: <scheme> <token>` with another
scheme, or as the password of `Authorization: Basic`. ssoxy rejects requests without it and
removes the header before forwarding, so the site sees only your cookies and other programs
on your machine cannot use the proxy. A tool that calls a public endpoint without the token, such
as a status check, needs `--allow-anonymous`: ssoxy then passes on requests with no
`Authorization` or `Proxy-Authorization` header at all without your session, as if the tool called
the site itself (see [SECURITY.md](SECURITY.md#calls-without-the-token)).

When a tool reads its URL, user name or token from environment variables, set them with
`--env`:

```sh
ssoxy-cookies run https://app.example.org --mcp --browser chrome --env 'APP_TOKEN={token}' --env 'APP_URL={url}' -- some-mcp-server
```

`{token}` can also sit inside a longer value, such as a variable of extra headers. ssoxy
replaces every `{token}` in `--env` values, and refuses one in the command's arguments, since other
users on the machine can read those:

```sh
ssoxy-cookies run https://vault.example.org --browser chrome --env 'VAULT_ADDR={url}' --env 'VAULT_HEADERS={"Authorization":"Bearer {token}"}' -- vault kv get secret/app
```

Quote the placeholders in PowerShell, which reads `{...}` as a script block, and in fish, which
expands it. Windows PowerShell 5.1 also drops double quotes inside an argument, which breaks JSON
such as `VAULT_HEADERS`; PowerShell 7.3 and later pass it whole. MCP host configurations in JSON
need no quotes. A variable that must hold the text `{url}` or `{token}` itself can be set before
ssoxy starts: the command inherits it unchanged. An argument can't hold them: ssoxy replaces
`{url}` anywhere in the arguments (curl's `-w '%{url}'` becomes `%http://127.0.0.1:<port>`) and
refuses `{token}` there. Write a tool's own `{url}` or `{token}` another way: curl's
`-w '%{url_effective}'`, or a format file read with `-w @file`, instead of `%{url}`, and another
variable name instead of curl's `{{token}}`.

When the command sends its own `Authorization`, such as an API token for the app behind an
identity-aware proxy that lets your browser session in, put ssoxy's token in `Proxy-Authorization`
instead, in the same forms. ssoxy accepts it there, never sends it on, and passes the command's own
`Authorization` to the site. mcp-grafana, with a service account token of its own in
`GRAFANA_SERVICE_ACCOUNT_TOKEN`:

```sh
ssoxy-cookies run https://grafana.example.org --mcp --browser chrome --env 'GRAFANA_URL={url}' --env 'GRAFANA_EXTRA_HEADERS={"Proxy-Authorization":"Bearer {token}"}' -- mcp-grafana
```

A command that can't add a header can use ssoxy as its HTTP proxy. In an `--env` value, `{proxy}`
becomes `http://ssoxy:<token>@127.0.0.1:<port>`, and the command's HTTP client sends the token in
`Proxy-Authorization` by itself. Give the command `http://ssoxy.invalid` as the site's URL, followed
by the site's path as with `{url}`: ssoxy sends the request on to the site over HTTPS with your
session. `.invalid` names don't resolve, so a command that skips its proxy fails at the DNS lookup
and sends nothing, unless your resolver answers for them anyway: a search domain with a wildcard
record, or a resolver that rewrites NXDOMAIN answers. ssoxy answers only for that name over plain
HTTP. A request there with `Sec-Fetch-Site` gets `403`, and one whose `User-Agent` names a browser
counts as a page's: an expired session doesn't open the login page or read Chromium's cookies again,
and `ssoxy-ui` sends it without your session. Tools that imitate a browser (got-scraping, impit,
yt-dlp, curl_cffi) can land in any of these, depending on the fingerprint they pick, so check what
yours sends. The Argo CD MCP server, with its own token in `ARGOCD_API_TOKEN`:

```sh
ssoxy-cookies run https://argocd.example.org --mcp --browser chrome --env 'HTTP_PROXY={proxy}' --env NO_PROXY= --env no_proxy= --env NODE_USE_ENV_PROXY=1 --env ARGOCD_BASE_URL=http://ssoxy.invalid -- argocd-mcp stdio
```

A command that needs the site's own `https://` URL, such as a scraper or a browser, can take
`{proxy}` as its HTTPS proxy. ssoxy answers its `CONNECT` to the site's host itself, with a
certificate from a CA it makes for the run, and sends each request on with your session; a `CONNECT`
to any other host, and `http://` to any host but ssoxy's own names (`{url}` and `ssoxy.invalid`), go
through without it. The command has to trust that CA: `{ca}` becomes the path of its certificate, in
an argument or an `--env` value, such as `NODE_EXTRA_CA_CERTS={ca}` for Node.js. ssoxy drops the
CA's key once it has signed the site's certificate, and a name constraint limits the CA to the
site's host and its subdomains. Another site's page never gets the session through the tunnel, and a
browser that uses `{proxy}` must leave `ssoxy.invalid` out of it: see
[SECURITY.md](SECURITY.md#https-through-the-proxy) and the recipes in
[docs/scrapers.md](docs/scrapers.md). curl on Windows checks revocation, which a CA made for the run
can't answer, so it needs `--ssl-revoke-best-effort`; other builds ignore it:

```sh
ssoxy-cookies run https://en.wikipedia.org --browser brave --env 'HTTPS_PROXY={proxy}' --env NO_PROXY= --env no_proxy= -- curl -s --ssl-revoke-best-effort --cacert '{ca}' 'https://en.wikipedia.org/w/api.php?action=query&meta=userinfo&format=json'
```

[docs/scrapers.md](docs/scrapers.md) has tested recipes for Python, Node.js, Scrapy, Playwright,
Crawlee and open-source Apify actors.

ssoxy sets `http_proxy` to the same value, or `HTTP_PROXY` for `http_proxy={proxy}`, and the same
for `HTTPS_PROXY`, unless `--env` sets it too: curl, Python and Node.js prefer the lowercase name
and Go the uppercase one, so a proxy your shell sets in the other spelling would get the command's
requests, its own token included, in plain text. Clear `NO_PROXY` and `no_proxy` so an inherited `*`
doesn't send the command around ssoxy. Node.js's `fetch` needs `NODE_USE_ENV_PROXY=1`, from v22.21.0
and v24.0.0 on; older versions ignore proxy variables, so their requests fail at the DNS lookup.
.NET sends a proxy's password only when asked, and ssoxy asks. `kubectl` and `gh` send their token
only over HTTPS, so they can't use either way. See [ADR 0013](docs/adr/0013-proxy-authorization.md)
for which tools take which way.

ssoxy stops before it starts the command, with an error that says what to do, when:

- no argument or `--env` value has `{url}` or `{proxy}`, so the command would never reach the
  proxy;
- no `--env` value has `{token}` or `{proxy}`, so the command could not send the token, or an
  argument has one of them, where other users could read the token;
- the browser's cookie store cannot be read, or more than one of its profiles has cookies for
  the site (choose one with `--profile`). The error lists every profile it checked. A
  [shim](#use-it-with-a-cli) reads at its first request instead, which gets the error as a `401`.

When the browser has no session for the site yet, ssoxy opens the login page, asks you in a
[dialog](#dialogs) to sign in and click Continue, and starts the command anyway. An MCP host then
lists the server as connected instead of failed: hosts give a server little time to start (Claude
Code 30 seconds), often less than a login through SSO takes. Until it has read your session, ssoxy
answers the command's requests with `401` instead of sending them without your cookies; in a
terminal, a request waits for the dialog instead. Continue reads your session right away, with no
restart, and the dialog comes back if the session is still missing. Some methods need one more step
after the login, which the dialog names:

- `ssoxy-cookies` on Windows with a Chromium-based browser: quit the browser, since ssoxy can read
  its cookies only while it is closed (see [Supported browsers](#supported-browsers)). Firefox can
  stay open.
- `ssoxy-devtools --devtools dedicated`: close the window ssoxy opened, since ssoxy can read that
  profile only while nothing else has it open.
- `ssoxy-capture` and `ssoxy-browser` stop instead of starting logged out where no dialog can show
  (with `--ask never`, or with `CI` set): each read of `ssoxy-capture` takes the keyboard, and
  `ssoxy-browser` stops when its tab lands on the login page.

Without a dialog, ssoxy tells you in a [notification](#notifications) instead, and a later request
picks the session up once you have logged in.

To see which cookies would be sent, names only:

```sh
ssoxy-cookies cookies https://app.example.org --browser chrome
```

## Try it with Wikipedia

Wikipedia's API accepts the session cookie of a logged-in user, and anyone can create an
account, so it is a quick way to check that ssoxy works.

1. Log in at <https://en.wikipedia.org> in your browser. On Windows, quit a Chromium-based
   browser afterwards (see [Supported browsers](#supported-browsers)).
2. Ask the API who you are. curl 8.3 or later can read the token from the environment:

   ```sh
   ssoxy-cookies run https://en.wikipedia.org --browser brave --env 'TOKEN={token}' -- curl -s --variable %TOKEN --expand-user "ssoxy:{{TOKEN}}" '{url}/w/api.php?action=query&meta=userinfo&format=json'
   ```

   The answer has your user name. If it says `"anon"`, the browser had cookies for
   Wikipedia but no logged-in session.

## Use it from an MCP host

Put ssoxy in front of the server's command in the host's configuration:

```json
{
  "mcpServers": {
    "app": {
      "command": "ssoxy-cookies",
      "args": [
        "run", "https://app.example.org", "--mcp", "--browser", "chrome", "--env", "APP_TOKEN={token}", "--",
        "mise", "x", "npm:some-mcp-server", "--",
        "some-mcp-server", "--url", "{url}"
      ]
    }
  }
}
```

The server must send `APP_TOKEN` as its API token, as described above. `mise x` installs the
server on first use and runs it, as `npx` or `uvx` would. For a Python server, write
`mise x uv pypi:<package>`: mise's Python backend needs uv or pipx, and naming `uv` in the
command installs it. On Windows `mise x` also avoids a problem: `npx` is a `.cmd` script
there, and ssoxy starts commands directly, which only finds `.exe` files by name.
[docs/mcp-servers](docs/mcp-servers/README.md) has tested configs for specific servers, and
lists the ones known not to work.

Verified configurations for specific servers, with what to expect from each:
[Argo CD](docs/mcp-servers/argocd.md) and [Grafana](docs/mcp-servers/grafana.md).

To keep servers running in the background under [MCPProxy](https://mcpproxy.app), see
[docs/mcpproxy.md](docs/mcpproxy.md). ssoxy needs Docker isolation turned off there, and a few
environment variables passed on.

Some apps refuse cookie-only calls to their API, for example by answering anything under
their API path without an `Authorization` header with an empty result. ssoxy cannot help with
those, because it sends only your cookies.

### Remote MCP servers

Some MCP servers run on a web server, behind the same browser login as the rest of the site:
Google IAP, oauth2-proxy, Cloudflare Access, or the app's own login, as for
[TeamCity's](docs/mcp-servers/teamcity.md) and
[Jenkins'](docs/mcp-servers/jenkins.md#the-mcp-server-plugin) MCP servers. MCP hosts can
connect to remote servers, but not with a browser session. `mcp` gives the host a local server
on stdio that sends every message on to the remote one, with your session attached:

```json
{
  "mcpServers": {
    "app": {
      "command": "ssoxy-cookies",
      "args": ["mcp", "https://app.example.org/mcp", "--browser", "chrome"]
    }
  }
}
```

It takes the method's own flags, as `run` does, with no command and no token. When your session
expires, the call fails with an error that asks the host to open ssoxy's sign-in page, which takes
you through logging in to the site. A host that shows such pages (MCP's URL elicitation) shows it
for a tool call, a prompt or a resource. For anything else, such as a start while you're signed
out, and for any other host, ssoxy asks you to sign in itself, as for `run`. Claude Code 2.1.334
shows the page only for a tool call, so ssoxy's dialog is what you see when it starts the server
signed out. The page answers only browsers running as you, on the same side of WSL as ssoxy. Once
ssoxy sees your new login (right away when you click Continue in its dialog, otherwise
[how soon](#how-it-works) depends on the method), the next call works. A server that starts while
you're signed out starts anyway, and lists its tools once you've signed in. It speaks MCP's
Streamable HTTP transport, in the versions with sessions (2025-03-26 to 2025-11-25) and in stateless
2026-07-28, and starts a new MCP session when the server drops one. It does not speak
the deprecated HTTP+SSE transport. Every method has `mcp` except `ssoxy-ui`, which can only make GET
requests. With `ssoxy-browser`, streamed answers such as progress notifications reach the host only
when the call ends, and the server cannot send anything between calls. A server on a 2025 version
that asks the host something during a call (sampling, elicitation, its roots) never gets the answer
there, so the call fails after the browser's 5 minute limit. See
[ADR 0010](docs/adr/0010-remote-mcp-servers.md).

### Remote MCP servers over HTTP

`serve` hands a host the same remote server as a URL on `127.0.0.1`, so the host's own sign-in
replaces ssoxy's dialogs and notifications:

```sh
ssoxy-cookies serve https://app.example.org/mcp --port 8931 --browser chrome
```

Add `http://127.0.0.1:8931/mcp` to the host as a Streamable HTTP server, for example with
`claude mcp add --transport http app http://127.0.0.1:8931/mcp`. While you're signed out, the host
shows the server as needing authentication. Its sign-in opens ssoxy's page, which opens the site's
login in the browser ssoxy reads, waits until ssoxy finds your session, and asks you to let the host
in. When the session ends at the site, the host asks you to sign in again. `serve` runs until you
stop it, and only programs running as you can connect to it ([SECURITY.md](SECURITY.md#serve)),
so run the host on the same side of WSL as `serve`: ssoxy refuses a connection from the other side.
Hosts stay signed in when `serve` restarts. MCPProxy can connect to `serve`
([docs/mcpproxy.md](docs/mcpproxy.md#a-remote-server-over-http)), and will start it too once
[smart-mcp-proxy/mcpproxy-go#2136](https://github.com/smart-mcp-proxy/mcpproxy-go/pull/2136) is
released.
<!-- TODO: say "MCPProxy can start `serve` for you" once https://github.com/smart-mcp-proxy/mcpproxy-go/pull/2136 is merged and released, and name that version. -->

`ssoxy-cookies` and `ssoxy-devtools` have `serve`. See
[ADR 0014](docs/adr/0014-serve-over-http.md).

### Dialogs

ssoxy asks in a native dialog before it does something on your screen, and guides you when you must
sign in:

- Before `ssoxy-ui` or `ssoxy-capture` takes the keyboard and mouse, it asks whether it may, naming
  the site and the browser. "Not now" is the default button, and no answer within a minute counts as
  Not now. Then nothing touches the screen, and the request fails with a message that says so
  (`503`). For a minute after that, requests that need the screen fail the same way without asking
  again; then the next one asks, and a restarted ssoxy asks at once. Only one ssoxy process drives
  the screen at a time: the others wait for it. `ssoxy-capture` asks at the first request that
  needs your session, not when it starts. Under [`mcp`](#remote-mcp-servers) that request is the
  host's `initialize`, so the question still comes while the host waits for the server to start.
- If you type, click, scroll or move the mouse while it drives the browser, it stops before its
  next burst of keys and asks whether to try again. Try again counts as your OK; Cancel, the
  default, works as Not now. This works on Windows and macOS; on Linux the read stops only if the
  browser loses the focus.
- When you must sign in, at start or when your session expired, it opens the login page and asks
  you to sign in there, with your method's extra step, then click Continue. Continue reads your
  session at once; for `ssoxy-capture` it also lets the capture take the screen, which the dialog
  says. One dialog per site, however many ssoxy processes need it. In a terminal, the requests of
  the process that shows the dialog wait for it and go on once Continue finds your session, so the
  command carries on. Under an MCP host, or in another ssoxy process, a request gets a `401` at once
  that says to sign in as the dialog asks. For an [`mcp`](#remote-mcp-servers) server whose host
  shows ssoxy's sign-in page, the host guides the sign-in for a tool call instead.

Turn them off with `--ask never` or `SSOXY_ASK=never` (`off`, `false` and `0` work too), for example
to run a screen method unattended. They are off when `CI` is set, unless you pass `--ask always`, and
where no dialog can show: no desktop session, or Linux without `zenity` or `kdialog`. ssoxy then
does what it did before: a notification, and for the screen methods a 5-second heads-up before it
takes the keyboard. Windows shows a task dialog, macOS an alert through `osascript`, and Linux
`zenity` or `kdialog`. They work with no terminal, as under an MCP host that runs in the background.
See [ADR 0011](docs/adr/0011-dialogs.md).

### Notifications

An MCP host usually hides ssoxy's stderr, so ssoxy also shows a desktop notification when you need
to know something:

- when you must act: it stopped (with the fix, such as logging in or quitting the browser), it
  found no session at start or your session expired and it opened the login page, re-reading your
  session failed for another reason (with the fix, once a minute across all ssoxy processes), the
  browser asks you to allow remote debugging, or `ssoxy-browser` lost the browser;
- before `ssoxy-ui` or `ssoxy-capture` takes the keyboard, 5 seconds ahead so you can let go, when
  no [dialog](#dialogs) asked you, and after, with what it got (the site, and the cookie names for
  `ssoxy-capture`, never values).

The other methods stay quiet while they work. Every message is also a line on stderr. Turn
notifications off with `--notify never` or `SSOXY_NOTIFY=never` (`off`, `false` and `0` work too);
they are off when `CI` is set, unless you pass `--notify always`. Windows shows them as "ssoxy" (ssoxy registers that name under
`HKCU\Software\Classes\AppUserModelId\felipecrs.ssoxy`), macOS as Script Editor (on macOS 15 and
earlier, allow Script Editor to notify: run `display notification "ssoxy"` once in Script Editor),
and Linux through your desktop's notification service. On macOS, dismiss a notification rather
than click it while `ssoxy-ui` or `ssoxy-capture` runs: clicking opens Script Editor, and ssoxy
stops rather than type into it. See [ADR 0008](docs/adr/0008-notifications.md).

## Web tools for agents

`ssoxy-webtools` is an MCP server with tools that load pages in a real browser: web search, a page
as Markdown, a website's own search, product search across Mercado Livre, Amazon Brazil,
AliExpress, KaBuM!, Magazine Luiza, Casas Bahia and Google Shopping, hotels for a trip's dates
from Google Hotels, cashback rates from CompareMania, and actions such as claiming a free game,
each one confirmed by you. No API key, no sign-up:

```json
{
  "mcpServers": {
    "web": {
      "command": "mise",
      "args": ["x", "packslip:github.com/felipecrs/ssoxy/ssoxy-webtools", "--", "ssoxy-webtools", "mcp"]
    }
  }
}
```

It loads pages in ssoxy's own profile of your browser, without a window, and in your running
browser for sites that turn an automated browser away, such as Google, once you turn on remote
debugging or allow the site in the ssoxy extension. ssoxy does not hide that its browser is
automated and never solves a captcha: when one shows in your browser, the agent's host can ask
you to answer it in that tab, and otherwise the agent gets what happened and what to do. Each site is a few lines of JSON, and you
can add your own or one someone shared with `ssoxy-webtools add`. See [docs/webtools.md](docs/webtools.md) and
[ADR 0017](docs/adr/0017-web-tools.md).

## Use it with a CLI

For a command-line tool you type yourself, a shim saves you the `run` line: it is a command of the
tool's own name that runs the tool through ssoxy, so you keep typing `teamcity run list`.

```sh
ssoxy-extension shim add teamcity https://teamcity.example.org \
  --env 'TEAMCITY_TOKEN={token}' --env 'TEAMCITY_URL={url}' --env TC_INSECURE_SKIP_WARN=1
```

`shim add` takes the arguments of a `run`, without the command, and saves the ones you type as a new
site `teamcity` in your [config file](#configuration), with `"shim": true`; a `browser` at the top
of the file stays there. For a site the file has already, `shim add teamcity` alone makes it a
shim, and you change the site by editing the file. It puts a `teamcity` that starts `ssoxy-extension` in
ssoxy's shim directory. Add that directory to `PATH` ahead of the real tool, once: `shim add` prints
the line for your shell. From then on,
`teamcity run list` runs that `run` with the real `teamcity`, found further down `PATH`, and passes
what you type after `teamcity` as you typed it. After `--`, give the command when it is not the
name, such as `-- mise x github:JetBrains/teamcity-cli -- teamcity` to have mise fetch it.

Every call of a shimmed tool reads your session again at its first request, so a call that sends
none, such as `teamcity --help`, reads nothing and shows no dialog. When you are signed out, a
call in a terminal waits while ssoxy's [dialog](#dialogs) guides you, then carries on, unless the
tool gives up first (Vault after 60 seconds). The method must read your session without asking you:
`ssoxy-extension`, or `ssoxy-cookies` where it can read the browser's store (always with Firefox;
with a Chromium-based browser, on Windows only while it is closed and on macOS only with Always
Allow, see [Supported browsers](#supported-browsers)), or `ssoxy-devtools --devtools dedicated`.
The others ask you or take the keyboard on every run, so they can't make shims.

- `shim list` shows what each shim runs and what stops it from working, and `shim remove <name>`
  removes one (the site stays). `shim sync` makes the shims the config file asks for and removes
  the others: run it once per method binary on a new machine whose config file came with your
  dotfiles, or after moving ssoxy.
- `SSOXY_SHIM_BYPASS=1 teamcity ...` runs the real tool without ssoxy, for another server or your own
  token.
- A shim prints only errors and what needs you; `SSOXY_QUIET=0` shows when it reads your session
  and how many cookies it sends.

Tested lines: [TeamCity](docs/cli/teamcity.md), [Grafana](docs/cli/grafanactl.md) and
[Vault](docs/cli/vault.md). See [ADR 0012](docs/adr/0012-cli-shims.md).

## Configuration

Name your sites once in `~/.config/ssoxy/config.jsonc`, the same path on every OS
(`%USERPROFILE%\.config\ssoxy\config.jsonc` on Windows), and use the name where the URL went:

```jsonc
{
  "$schema": "https://raw.githubusercontent.com/felipecrs/ssoxy/master/schema/config.schema.json",
  // Defaults for every site.
  "method": "cookies",
  "browser": "brave",
  "sites": {
    // ssoxy-cookies mcp app, in an MCP host's config
    "app": {
      "url": "https://app.example.org/mcp",
      "login-url": "https://app.example.org"
    },
    // the teamcity shim, and ssoxy-extension run teamcity -- teamcity run list, which runs the real
    // teamcity: its shim steps aside inside a run of its own site
    "teamcity": {
      "url": "https://teamcity.example.org",
      "method": "extension",
      "env": {"TEAMCITY_TOKEN": "{token}", "TEAMCITY_URL": "{url}", "TC_INSECURE_SKIP_WARN": "1"},
      "shim": true
    }
  }
}
```

- A site's keys are the flags of the same name: `login-url` is `--login-url`, `env` holds one
  `--env` per variable, and `profile`, `devtools` or `port` go to the commands that take them.
  `run`, `mcp` and `cookies` take a site's name in place of its URL, and so does a shim.
- `env` takes the placeholders `--env` takes: `{token}`, `{url}`, `{proxy}` and `{ca}`. Keep a tool's own
  token out of the file, which may end up in a public repository; the tool still reads it from its
  config or your environment.
- A flag you type wins over the file, and so do `SSOXY_ASK`, `SSOXY_NOTIFY` and `SSOXY_QUIET`; a
  variable you set with `--env` replaces the site's of that name. A site's own value wins over the
  defaults at the top: `method`, `browser`, `ask`, `notify` and `quiet`.
- `method` names the binary that runs the site (`extension` for `ssoxy-extension`); the others
  refuse it. `command` is what `run <site>` runs when no `--` follows, by default the site's name.
  Its program is a name on `PATH`, a full path, or a path under `~/`; ssoxy refuses another
  relative path, which would run a different program in each directory you call it from.
  `SSOXY_CONFIG` and `SSOXY_HOME` must be full paths too.
- It is JSON with comments and trailing commas. Editors check it against the schema `$schema`
  names. ssoxy stops at a wrong value and says where, and skips a key it doesn't know with a
  warning (a quiet shim keeps it to itself): on another machine, a newer ssoxy may have added it.
- It can be a link into your dotfiles repository. ssoxy writes it only for `shim add` and
  `shim remove`, changes only the member they add or remove, keeps your comments and layout, and
  writes through the link. A link to nothing, such as a repository you haven't cloned yet, stops
  ssoxy with an error instead of passing for an empty file. Nothing in it is tied to one machine;
  `shim sync` makes the shims on a new one. On Windows a symbolic link needs Developer Mode; without it, link the folder with a
  junction (`mklink /J %USERPROFILE%\.config\ssoxy <repository>\ssoxy`) or set `SSOXY_CONFIG` to
  the file in your repository.
- `XDG_CONFIG_HOME` moves it to `$XDG_CONFIG_HOME/ssoxy/config.jsonc`, and `SSOXY_CONFIG` names
  another file.

See [ADR 0015](docs/adr/0015-config-file.md).

## How it works

```mermaid
sequenceDiagram
    participant Tool as MCP server (child)
    participant Proxy as ssoxy on 127.0.0.1
    participant Store as Browser cookie store
    participant Site as https://app.example.org

    Proxy->>Store: Read the named browser's cookies for the site (once, at start)
    Proxy->>Tool: Start the command with the local URL and a token
    Tool->>Proxy: GET /api/json with the token in Authorization
    Proxy->>Site: GET /api/json with your cookies, Origin and Referer set for the site, no token
    Site-->>Proxy: 200, maybe with Set-Cookie
    Proxy-->>Tool: 200 (Set-Cookie stays in ssoxy's memory)
    Note over Proxy,Site: The site answers 401, redirects to a login site, or serves a login page
    Proxy->>Store: Read the cookies again, unless read moments ago, and retry once
    Proxy-->>Tool: Still failing: 401, and the login page opens in your browser
```

ssoxy keeps the cookies in memory and reads the browser's store again only after an
authentication failure, at most once every 3 seconds, counting the read at startup (once a
minute for ssoxy-devtools and ssoxy-capture, whose reads pop a dialog or take over a window). A
failure within that time skips the read: ssoxy retries only if the last read came after the
request went out, and otherwise answers 401 and opens the login page. When that read is older
than the request, the 401 says when ssoxy reads again, in its message and in `Retry-After`.

How soon ssoxy sees a new login depends on where the method finds it. ssoxy-extension reads the
browser's live cookies, and ssoxy-browser and ssoxy-ui send each request through the browser, so
the next read or request after the login has it. ssoxy-cookies reads the cookie store on disk,
where a Chromium-based browser writes a change
[30 seconds later](https://github.com/chromium/chromium/blob/c34b04e4fd834e5abbfe57bd879315ea3d5e01e5/net/extras/sqlite/sqlite_persistent_cookie_store.cc#L1239-L1242)
(at once only when 512 changes are waiting): in [the SSO lab](docs/e2e-tests.md#the-sso-lab), the
first call that worked came 24 to 30 seconds after the login. Firefox writes a persistent cookie at
once, and a session-only one with its next session save, at most
[15 seconds](https://github.com/mozilla-firefox/firefox/blob/ee23a38e85184f2c37c9f1ee1e2372f8221ba565/modules/libpref/init/StaticPrefList.yaml#L2090-L2092)
after the page load (see ⁴ under [Supported browsers](#supported-browsers)): in ssoxy's tests,
that cookie was readable 12 to 15 seconds after the login. ssoxy-devtools and ssoxy-capture see
it at their next read, up to a minute after the last one. The [`mcp`](#remote-mcp-servers) bridge
waits for the next read and sends the call again when that read is 3 seconds away or less, so with
ssoxy-extension a login that finishes in those seconds works on the same call.

An expired session is a `401`, a redirect to another host, or an HTML page served with `2xx` to a
client that asked for JSON. A `403` that is not JSON may be a refused permission or a sign-in page
(Jenkins and oauth2-proxy answer a logged-out browser with a `403` page), so ssoxy reads the
session again and retries once. If the `403` stays, ssoxy passes it on unchanged and opens no
login page, but says where to log in in case you are logged out. A JSON `403`, a `404` or a `5xx`
page always passes straight through. ssoxy-devtools and ssoxy-capture read the session at most
once a minute, because each read costs you an Allow dialog, a browser start or the keyboard.
Grafana's `401` with `session.token.rotate` is not an expiry either: the session is valid and
Grafana wants its token rotated, so ssoxy rotates it the way Grafana's web page does and retries
once (see [the Grafana recipe](docs/mcp-servers/grafana.md#session-token-rotation)).

It sets `Host`, `Origin` and `Referer` to the site, because many apps check them on
cookie-authenticated writes, and it turns `Location` headers that point at the site back
into local URLs. For `mcp` it sends no `Origin`, since MCP servers check it against DNS rebinding
and refuse one they don't expect. `ssoxy-browser` can't leave it out: its requests are the tab's
own `fetch` calls, and the browser adds the tab's origin. Writes also get the CSRF token the site's
own pages send: its `XSRF-TOKEN` or Django `csrftoken` cookie copied into `X-XSRF-TOKEN` or
`X-CSRFToken`, and, after a `403`, Jenkins' crumb or TeamCity's `X-TC-CSRF-Token`, which ssoxy
fetches with your session and then sends with every write (see
[SECURITY.md](SECURITY.md#csrf-tokens)). Response bodies stream through, so SSE, long polling and
streamable HTTP MCP work. WebSocket connections are not supported: ssoxy answers them `501`.

Behind a corporate proxy, ssoxy's own requests to the site follow `HTTPS_PROXY` and `NO_PROXY`.
When the command gets `HTTP_PROXY`, `HTTPS_PROXY` or `ALL_PROXY` (in either case), ssoxy adds
`127.0.0.1` and `localhost` to whichever of `NO_PROXY` and `no_proxy` it gets, after any hosts
already there, or sets both when it gets neither, so its HTTP client reaches the local proxy
directly. A proxy set only in the system settings (the
Windows Internet settings, macOS network settings) is left alone: a `no_proxy` on its own makes
Python ignore the system proxy for every host. If a client sends `127.0.0.1` to that proxy, add
`127.0.0.1` to the proxy exceptions in the system settings.

When the session has expired, ssoxy prints one line to stderr, which most MCP hosts show in
the server's status, and opens the login page and shows a [dialog](#dialogs) (or a
[notification](#notifications)), once even if several ssoxy processes hit the same site. A method that takes `--browser` opens it in that
browser, since logging in to another one would not help. It then answers `401` and keeps running,
so a call works again once ssoxy sees your new login ([how soon](#how-it-works) depends on the
method), with no restart. [ADR 0001](docs/adr/0001-process-model.md) explains why
ssoxy is a wrapper you run per command and not a background service.

That `401` and ssoxy's other answers of its own are JSON, such as
`{"error": "session_expired", "message": "ssoxy: the session for … expired; log in at …"}`, for a
client that accepts JSON or sends no `Accept`, and plain text otherwise. API clients read error
bodies as JSON, so the message reaches the model instead of a parse error. Vault's clients, which
send `X-Vault-Request: true` and print only an `errors` list, get the message in `errors` too.

For a remote MCP server behind a browser login, `mcp` runs ssoxy's own MCP client against
the proxy; see [Remote MCP servers](#remote-mcp-servers).

## Security

ssoxy defends against callers that do not share your access:

- Web pages open in your browser could try to reach the proxy (CSRF, DNS rebinding). At ssoxy's own
  names, a loopback `Host` or `ssoxy.invalid` as the command's proxy, ssoxy rejects any request that
  carries a browser `Origin` or `Sec-Fetch-Site` header, except on `mcp`'s own sign-in page, which
  has its own checks ([SECURITY.md](SECURITY.md#serve)), and it refuses a request for any other host
  unless it comes through `{proxy}` with the token. Inside the HTTPS tunnel to the site, those
  headers decide whether a request gets your session, and an `http://` request through `{proxy}` to
  another host goes out as it came, without your session, except to a loopback, private or other
  special-use address, which ssoxy refuses. A request another site's page sent never opens the login
  page or notifies ([SECURITY.md](SECURITY.md#https-through-the-proxy)).
- Other programs and users on the same machine can reach `127.0.0.1` too, so every request
  must carry the random token ssoxy put in place of `{token}`. ssoxy removes it before
  forwarding. With `--allow-anonymous`, a request with no token at all goes to the site
  without your session.
- ssoxy reads only the browser you name with `--browser`, and sends cookies only to the site
  you name.
- Cookie values never go to disk, logs or error messages, and the command never sees the
  site's `Set-Cookie` headers.

Reading a browser's cookies and replaying them is also how infostealer malware works. The
difference is who runs it and where the cookies go: here, nowhere off your machine.
[SECURITY.md](SECURITY.md) covers this in full.

## Supported browsers

Chromium-based browsers, and Firefox for `ssoxy-cookies`. ssoxy reads cookies with
[`rookie-cookies`](https://github.com/teng-lin/rookie-cookies). The other methods drive the
browser, through DevTools, an extension or its window, and take only the Chromium-based ones.

| Browser  | Linux | macOS | Windows |
|----------|:-----:|:-----:|:-------:|
| Chrome   | yes   | yes¹  | only closed, `app-bound` build²³ |
| Edge     | yes   | yes¹  | no³     |
| Brave    | yes   | yes¹  | only closed² |
| Chromium | yes   | yes¹  | only closed² |
| Vivaldi  | yes   | yes¹  | only closed² |
| Firefox  | yes⁴  | yes⁴  | yes⁴    |

¹ macOS asks for your login password to let `security` use the browser's key in the login
Keychain, the key that also protects its saved passwords and card numbers. The dialog names only
`security`, so it looks the same when another program asks. Allow covers one read, so macOS asks
again on the next. Always Allow lasts across ssoxy updates, but it also lets any process running
as you read that key without asking (see [SECURITY.md](SECURITY.md#macos-keychain-prompts)).

² On Windows, a running Chromium browser keeps its cookie database locked, so ssoxy can only
read it while that browser is closed. ssoxy stops with an error saying so. Closing the
browser also deletes session-only cookies unless it is set to continue where you left off,
so use the site's "remember me" option if it has one.

³ Chrome 127 and later, and Edge, encrypt cookies on Windows with App-Bound Encryption
("v20"). Reading them means injecting code into a browser to ask its elevation service for the
key, which is what infostealers do, so the default build leaves that code out. For Chrome you can
opt in with the `app-bound` feature. It needs no elevated terminal, but security software may flag
it ([Company machines](docs/company-machines.md#app-bound-encryption) has what Microsoft Defender
did with it). The feature lives only in `ssoxy-cookies`, so no other method's binary carries that
code.

```sh
cargo install --locked --git https://github.com/felipecrs/ssoxy ssoxy-cookies --features app-bound
```

Only Chrome has been tested with that build.

⁴ Firefox keeps its cookies unencrypted, so ssoxy reads them with no key and no prompt, while
Firefox runs, on every OS (see [SECURITY.md](SECURITY.md#firefox)). It reads the profile Firefox
opens, unless `--profile` names another. Firefox, ESR, Beta, Developer Edition and Nightly share
one list of profiles, `profiles.ini`, where each installation that has run names the profile it
opens, even after it is removed. When the list names more than one, or none, ssoxy reads every
profile and needs exactly one logged in to the site. It sends the cookies a normal window sends: not those of
containers or private windows, and a partitioned cookie only to the site it was set under.

- Session-only cookies reach the disk with Firefox's next session save, at most 15 seconds after a
  page load or other tab change, or up to an hour after one once Firefox has been
  [idle for 3 minutes](https://github.com/mozilla-firefox/firefox/blob/ee23a38e85184f2c37c9f1ee1e2372f8221ba565/browser/app/profile/firefox.js#L1594-L1598).
- After Firefox quits, its session store still holds them, so ssoxy keeps sending them, though
  Firefox drops them at its next start unless it restores the previous session.
- If the session store can't be read, ssoxy sends only the persistent cookies, with no warning:
  `rookie-cookies` 0.6 skips that file silently.
- With "Never remember history", Firefox keeps cookies only in memory, so ssoxy finds none, and its
  error says so.
- On Linux, ssoxy finds profiles in `~/.mozilla/firefox` (and Snap's and Flatpak's), but not yet in
  `~/.config/mozilla/firefox`, where Firefox 147 and later
  [create new ones](https://bugzilla.mozilla.org/show_bug.cgi?id=259356) when `~/.mozilla` doesn't
  exist. <!-- TODO: link the rookie-cookies issue for ~/.config/mozilla/firefox and remove this
  limit once it is fixed and released. The issue is drafted, to be filed by the owner. -->

The table is about reading the cookie store. The screen method (`ssoxy-ui`) never reads cookies. It
runs on Windows, macOS and Linux (Wayland), and can drive any of the Chromium-based ones, though its
end-to-end tests drive only Chrome, and Chromium on KDE. On macOS it needs the Accessibility permission for the app you run it from
(your terminal, or the app that starts ssoxy-ui), and macOS asks for it the first time. That grant
covers everything the app runs, not only ssoxy-ui. The shortcuts it sends (Cmd+L, Cmd+A, Cmd+C)
need a keyboard layout with Latin letters; with a Russian, Greek or other non-Latin layout active,
switch layouts first. In attach mode on macOS it types into whichever window of the browser has
focus at each step, not a window fixed when the read starts, so keep the window you want read in
front until the read ends. Switching to another window of the same browser mid-read moves the
keystrokes there, and that window loads the page. The read is still checked against the requested
URL, so it does not return another page's body.

On Linux the screen method runs on Wayland desktops whose portal offers remote control: GNOME and
KDE Plasma, not Sway, Hyprland or other wlroots compositors, and not X11. It types through the
desktop's RemoteDesktop portal, so the first read shows the desktop's own dialog: on GNOME turn on
"Allow Remote Interaction" and choose Share, on KDE choose Approve. Both remember the choice by
default, and later runs start without asking. It reads the browser's window title, address bar and
page over the accessibility bus, never the clipboard, so launch mode starts the browser with
accessibility on. Attach mode drives the browser you already run, which has to have started with
accessibility on: start it with `ACCESSIBILITY_ENABLED=1` in its environment, or turn accessibility
on for the session (on GNOME, `gsettings set org.gnome.desktop.interface toolkit-accessibility
true`; on KDE Plasma and others, `busctl --user set-property org.a11y.Bus /org/a11y/bus
org.a11y.Status IsEnabled b true`), then restart the browser. ssoxy refuses otherwise, before it
asks for the keyboard. As on macOS, the keyboard layout needs Latin letters: on GNOME, with a
Russian or other non-Latin layout active, switch layouts first (KDE is not tested). Before each
burst of keys (Ctrl+L, the URL,
Enter) it checks that the browser's window is the active one, and stops if it is not. A burst is
sent whole, so if focus moves while the URL is being typed, the rest of the URL goes to the new
window, but Enter is not pressed. `ssoxy-capture` works the same way on Linux, with its own
dialog the first time, and reads the session from DevTools over the accessibility bus too. See
[ADR 0009](docs/adr/0009-wayland-screen-methods.md).

When `ssoxy-cookies` finds no session, it lists every profile it checked and what went wrong
with each on stderr. Run `ssoxy-cookies cookies <url> --browser <browser>` to see that list
without starting anything.

## Exit codes

| Code | Meaning |
|------|---------|
| the command's own code | the command exited on its own (on Windows, all 32 bits of it) |
| `128` + signal number | the command was killed by a signal (Linux and macOS); after a Ctrl-C that kills it, ssoxy dies of `SIGINT` instead (see below), which shells show as `130` |
| `70` | ssoxy failed before or while running the command (details on stderr) |
| `2` | the arguments to ssoxy are wrong (usage on stderr) |

To stop, ssoxy passes `SIGTERM` on to the command, as MCP hosts send it, and kills the command if
it is still running 0.9 seconds later, before the host's own kill 1 or 2 seconds after its
`SIGTERM`. Ctrl-C in a terminal reaches the command too, and ssoxy waits for it to finish, however
long its cleanup takes. If the command dies of the Ctrl-C, ssoxy then dies of `SIGINT` too on Linux
and macOS, so the shell stops a script or loop that runs it, as it would without ssoxy; a command
that catches the Ctrl-C and exits keeps its exit code. A `SIGINT` from elsewhere it passes on as it
does `SIGTERM` when it is not in a terminal's foreground, as under an MCP host; in the foreground
ssoxy can't tell one from a Ctrl-C, so it waits. If ssoxy itself is killed, the command ends with it
on Windows (with anything it started) and on Linux; on macOS it keeps running. What the command
leaves running when it ends on its own, such as a browser it opened to log in, keeps running, as it
would without ssoxy.

## Install

ssoxy is a gallery of methods for borrowing your browser's session, one per binary. Each binary
ships and runs on its own, so you install only the methods you want, and one method's code and
dependencies never load inside another. That matters because the approaches differ in what they do
on your machine, and your environment's security software may object to one while leaving the rest
alone. `ssoxy-cookies` (read the browser's cookie store directly) is the friendly default; the six
methods are listed [below](#methods).

[mise](https://mise.jdx.dev) (2026.9.16 or later) is the primary path, through its
[packslip backend](https://mise.jdx.dev/dev-tools/backends/packslip.html). Every release since
v0.3.1 publishes a signed [packslip](https://packslip.dev) per method: a manifest of that method's builds, signed by
this repository's release workflow. Before installing, mise checks that signature against this
repository, picks the build for your OS and architecture, and checks the download's digest. Each
method is its own packslip project, `github.com/felipecrs/ssoxy/<method>`.

For one method:

```sh
mise use -g packslip:github.com/felipecrs/ssoxy/ssoxy-cookies
```

For several, list each one in a `mise.toml`:

```toml
[tools]
"packslip:github.com/felipecrs/ssoxy/ssoxy-cookies" = "latest"
"packslip:github.com/felipecrs/ssoxy/ssoxy-devtools" = "latest"
"packslip:github.com/felipecrs/ssoxy/ssoxy-browser" = "latest"
"packslip:github.com/felipecrs/ssoxy/ssoxy-extension" = "latest"
"packslip:github.com/felipecrs/ssoxy/ssoxy-ui" = "latest"
"packslip:github.com/felipecrs/ssoxy/ssoxy-capture" = "latest"
"packslip:github.com/felipecrs/ssoxy/ssoxy-webtools" = "latest"
```

`latest` skips a release for its first 24 hours (mise's `minimum_release_age`). To install a newer
one sooner, name its version: `mise use -g packslip:github.com/felipecrs/ssoxy/ssoxy-cookies@X.Y.Z`.

If you installed an earlier release through mise's github backend, remove that entry first so two
tools don't provide the same command, for example
`mise unuse -g 'github:felipecrs/ssoxy[matching=ssoxy-cookies]'`.

Each release has builds for Linux (x86_64 and aarch64), macOS (Apple silicon and Intel) and Windows
(x86_64, and ARM64 from v0.7.0). The Linux builds need glibc 2.28 or later: Debian 10, RHEL 8,
Ubuntu 20.04 and newer.

The macOS builds aren't notarized, so Gatekeeper blocks them when they come from a browser
download. mise's downloads don't carry that quarantine flag; for a browser download, see
[Company machines](docs/company-machines.md#downloads-and-gatekeeper).

With Cargo, from source, name the method's crate:

```sh
cargo install --locked --git https://github.com/felipecrs/ssoxy ssoxy-cookies
```

On Windows ARM64 the `aws-lc-sys` crate also needs `clang-cl`
([aws-lc-rs's Windows requirements](https://aws.github.io/aws-lc-rs/requirements/windows.html)): the "C++ Clang
Compiler for Windows" component of Visual Studio Build Tools, or LLVM's installer with `C:\Program Files\LLVM\bin`
on `PATH`, which is where CI's ARM64 builds find it.

On a company machine (no administrator rights, managed browsers, security software, a proxy), see
[Company machines](docs/company-machines.md).

Each method's archive also ships a build-provenance attestation, and each release a `SHA256SUMS`
file; see
[SECURITY.md](SECURITY.md#release-integrity) to verify a download by hand.

### Methods

Each method borrows the session a different way, with different trade-offs in reliability and in
what it does on your machine, and each is its own binary and its own packslip project, so the name
after `packslip:github.com/felipecrs/ssoxy/` picks the one you want:

- `ssoxy-cookies` (default): read and decrypt the browser's own cookie store. The only method that
  also reads Firefox.
- `ssoxy-extension`: a browser extension and a small native helper hand the cookies over.
- `ssoxy-devtools`: ask the browser for the cookies over its official developer-tools interface.
- `ssoxy-browser`: let the browser itself make each request, so no cookie is ever extracted.
- `ssoxy-ui` (experimental): drive the browser's own address bar as a last resort and read the body
  back from the page. GET only, reads small JSON bodies, and steals
  keyboard focus while it runs (a [dialog](#dialogs) asks you first). On Windows and
  macOS it passes the response through the clipboard. It clears the clipboard after every read, even
  a failed one, and on Windows asks clipboard history (Win+V) to delete the copy, warning when it
  cannot confirm that history kept none. A program watching the clipboard, Windows'
  cloud clipboard, a macOS clipboard manager and
  Universal Clipboard (to your other Apple devices) can still see or keep it; see
  [SECURITY.md](SECURITY.md#the-clipboard-for-the-screen-methods). On Linux (Wayland: GNOME and KDE
  Plasma) it reads the page over the accessibility bus instead, and the clipboard is never involved.
  Verified end to end in a Windows VM, locally and on CI, on a hosted macOS runner, and in GNOME and
  KDE Plasma containers; see [ADR 0006](docs/adr/0006-screen-automation.md) and
  [ADR 0009](docs/adr/0009-wayland-screen-methods.md).
- `ssoxy-capture` (experimental): copy the session once on screen, in your own browser, through its
  DevTools (the page's request, copied as cURL or, on Linux, read from the Headers pane), then
  replay it for every method, not only GET. It gets `HttpOnly` cookies without reading the cookie
  store, but only the ones the browser sends to the capture URL, and it needs DevTools allowed and
  in English. Windows, macOS (where it needs the Accessibility permission) and Linux on Wayland
  (GNOME and KDE Plasma). It drives DevTools with keystrokes and the accessibility tree, not the
  mouse, and takes the keyboard for a few seconds at start and on expiry, after a
  [dialog](#dialogs) asks you. On Windows and macOS the copied command passes through
  the clipboard as the `ssoxy-ui` read does, with the same cleanup, and on Windows the capture
  refuses to run while every copy is synced to the cloud clipboard. On Linux it reads the request's
  `Cookie` header from DevTools over the accessibility bus instead, and the clipboard is never
  involved; see [ADR 0007](docs/adr/0007-visible-cookie-capture.md) and [ADR
  0009](docs/adr/0009-wayland-screen-methods.md).

[ADR 0005](docs/adr/0005-per-method-binaries.md) records why ssoxy is a workspace of per-method
binaries and how a method plugs in.

## Set up the extension method

`ssoxy-extension` gets the cookies from your running browser through a small companion extension,
so it works while the browser is open, including Chrome and Edge on Windows, whose cookie store
`ssoxy-cookies` cannot read. You add the extension once per browser profile:

1. Install `ssoxy-extension` as shown in [Install](#install).
2. Register the native messaging host, the part of `ssoxy-extension` that the browser starts to
   talk to the extension, and have the browser add the extension. `--browser` takes `chrome`,
   `edge`, `brave` or `chromium`:

   ```sh
   ssoxy-extension install --browser chrome
   ```

   Until the extension is listed in the Chrome Web Store and Edge Add-ons
   ([web-store.md](docs/web-store.md)), `install` writes it for you to load unpacked and prints the
   steps, which [Load it unpacked](#load-it-unpacked) also has. Once it is listed, the browser adds
   it from its store, the Chrome Web Store or Edge Add-ons in Edge:

   - On Windows the browser adds the extension within a minute, and elsewhere the next time it
     starts. On Windows and macOS it adds the extension turned off and asks first: open the
     browser's menu, click "New extension added (ssoxy)" and enable it. On Windows, Chrome, Brave
     and Chromium read the same entry, so each of them that is installed offers the extension.
   - Google Chrome on Linux adds extensions only from folders root owns, and a snap browser keeps
     its profile in `~/snap`, so for those `install` prints the extension's store page, where you
     click "Add to Chrome".
   - Edge also runs the extension from the Chrome Web Store. If you added it from there,
     `install` keeps that copy rather than add a second one from Edge Add-ons. Where your
     organization allows only the Edge Add-ons copy, remove that one on `edge://extensions` and run
     `install` again.

   A snap or Flatpak browser starts the host in its sandbox: `install` registers it for Chromium's
   Flatpak too, and Ubuntu's Chromium snap needs a few more steps, in
   [Company machines](docs/company-machines.md#snap-and-flatpak-browsers).
3. Open the site in that browser, click the ssoxy icon in the toolbar (it starts under the puzzle
   piece) and allow the site. If the site keeps its session cookie on a parent domain, allow that
   domain too; the popup lists them.
4. Run your command as with any other method:

   ```sh
   ssoxy-extension run https://app.example.org --mcp --env 'APP_TOKEN={token}' -- some-mcp-server --url '{url}'
   ```

The popup says whether ssoxy is connected. Only one browser profile can serve ssoxy at a time. When
the host was missing, or another profile was serving ssoxy, the extension reconnects by itself
within a minute of the fix.

If the browser isn't running yet, `ssoxy-extension run` starts the command anyway and opens
nothing. Until the browser is up, the command's requests get `401` with a message to start it, and
the first request after that reads your session, with no restart. An MCP host that starts its
servers when you sign in, before your browser, keeps the server.

Once the extension comes from its store, the store keeps it up to date. The host keeps working
across mise upgrades, because the registration points at mise's `global` or `latest` link and not
at one version's folder. If the program the browser starts is gone, `ssoxy-extension run` says so
and prints the command that repairs it. `ssoxy-extension uninstall --browser <browser>` removes the
registration, and the entry that adds the store's copy, which the browser then removes the next
time it starts. If you remove the store's copy in the browser instead, the browser won't add it
again by itself: add it from its store page, which `install` prints.

If you loaded the extension unpacked before, remove that copy on the extensions page once the
store's copy is there, and allow your sites again in the store's copy. The two copies have
different IDs, so each keeps its own list of allowed sites. While both are installed, only one
serves ssoxy at a time, and the other's popup says to close or turn off the copy that is.

### Load it unpacked

Until the extension is in the stores, and later where the browser can't add it from its store, for
example because IT blocks extensions that other programs add, load it unpacked in Developer mode:

1. Write the extension and register the host:

   ```sh
   ssoxy-extension install --browser chrome --unpacked
   ```

   It writes the extension to `%LOCALAPPDATA%\ssoxy\extension` on Windows,
   `~/Library/Application Support/ssoxy/extension` on macOS and `~/.local/share/ssoxy/extension` on
   Linux, and prints the steps below with the exact folder.
2. Open `chrome://extensions` (`edge://extensions` in Edge, `brave://extensions` in Brave), turn on
   Developer mode, click "Load unpacked" and choose that folder. The folder picker may hide it:
   paste the path into its address bar (Cmd+Shift+G on macOS). The extension shows up as ssoxy, ID
   `mgdfnbnppokoknjioeopghebffgomfjk`.

After an upgrade, run `ssoxy-extension install --browser <browser> --unpacked` again and click the
extension's reload button on the extensions page. `uninstall` removes the extension's folder once no
browser is registered.

### Company policies

Companies can turn this method off by policy: extensions that other programs add
([`BlockExternalExtensions`](https://chromeenterprise.google/policies/#BlockExternalExtensions)),
Developer mode for unpacked extensions
([`ExtensionDeveloperModeSettings`](https://chromeenterprise.google/policies/#ExtensionDeveloperModeSettings)),
user-level native messaging hosts
([`NativeMessagingUserLevelHosts`](https://chromeenterprise.google/policies/#NativeMessagingUserLevelHosts)),
or this one host (`NativeMessagingBlocklist`). `ssoxy-extension install` names each policy in force
that stops it, and what IT would change. Where only machine-wide hosts are allowed, an administrator
registers the host with `ssoxy-extension install --browser <browser> --system`.
[Company machines](docs/company-machines.md) has the details, and
[ADR 0002](docs/adr/0002-browser-extension.md) the design.

## Development

The toolchain and tasks are in `mise.toml`:

```sh
mise run check   # fmt, clippy and tests
mise run build   # release binary
mise run e2e     # screen-method end-to-end tests, in a Windows VM (macOS runs on CI)
mise run e2e:wayland gnome   # the same tests in a GNOME (or kde) Wayland desktop container
mise run e2e:sso   # Grafana's MCP server through ssoxy-cookies, behind SSO, in Docker containers
```

The end-to-end tests run the real binary against a fake upstream server. The browser-backed methods
launch a real browser on a throwaway profile to reach that server, so those tests run only when
`SSOXY_REQUIRE_BROWSER` is set (CI sets it); `mise run check` starts no browser, and no test ever
reads your real session.

The screen methods (`ssoxy-ui` and `ssoxy-capture`) drive a real Chrome and inject keystrokes, so
their end-to-end tests run apart from the rest: `mise run e2e` runs them in a disposable Windows VM,
never against your own browser. A hosted Windows runner won't deliver the keystrokes to a launched
window, so the live read runs in the same VM on an Ubuntu runner with KVM; the normal CI only compiles
and lints the harness. All nine cases, four for `ssoxy-ui` and five for `ssoxy-capture`, pass there,
locally and on the Ubuntu KVM runner. On macOS the same cases, plus a macOS-only attach case, run
directly on a hosted macOS runner, a real Mac whose image already grants Accessibility to the runner,
and pass there too. On Linux the same cases, plus four Linux-only ones (two attach cases for
`ssoxy-ui`, two launch cases for `ssoxy-capture`), run in Wayland desktop containers, a headless
GNOME Shell and linuxserver.io's KDE webtop, through Docker (in WSL on Windows) and on an Ubuntu
runner, and pass on both. See [docs/e2e-tests.md](docs/e2e-tests.md).

## License

MIT
