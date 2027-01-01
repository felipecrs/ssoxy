---
title: Configuration file
description: Name your sites once in config.jsonc and use the name where the URL went. Every key, and ssoxy's environment variables.
sidebar:
  order: 2
---

Name your sites once in `~/.config/ssoxy/config.jsonc`, the same path on every OS
(`%USERPROFILE%\.config\ssoxy\config.jsonc` on Windows), and use the name where the URL went:

```jsonc
{
  "$schema": "https://ssoxy.felipecrs.com/schema/v0/config.json",
  // Defaults for every site.
  "method": "cookies",
  "browser": "chrome",
  // `ssoxy web` on its own: the extension, in Brave.
  "web": {"method": "extension", "browser": "brave"},
  // The sites that may use your session, with every method.
  "allow": ["app.example.org", "teamcity.example.org"],
  "sites": {
    // ssoxy mcp app, in an MCP host's config
    "app": {
      "url": "https://app.example.org/mcp",
      "login-url": "https://app.example.org"
    },
    // the teamcity shim, and ssoxy run teamcity -- teamcity run list, which runs the real
    // teamcity: its shim steps aside inside a run of its own site
    "teamcity": {
      "url": "https://teamcity.example.org",
      "method": "extension",
      "env": {"TEAMCITY_TOKEN": "{token}", "TEAMCITY_URL": "https://teamcity.example.org",
              "HTTPS_PROXY": "{proxy}", "NO_PROXY": "", "no_proxy": "", "SSL_CERT_FILE": "{ca}",
              "GODEBUG": "x509sslcertoverrideplatform=1"},
      "shim": true
    }
  }
}
```

## Keys

- A site's keys are the flags of the same name: `login-url` is `--login-url`, `env` holds one
  `--env` per variable, and `profile` or `port` go to the commands that take them. `run`, `mcp`,
  `request` and `cookies` take a site's name in place of its URL, and so does a shim. A site can't
  be named `config`: `ssoxy mcp config` is [its own command](/guides/mcp-host-config/).
- `port` is the proxy's port for `run`. For `mcp` it makes `ssoxy mcp <site>` serve over HTTP on
  that port, as [`--port`](/guides/remote-mcp/#over-http-ssoxy-mcp-port) does.
- `login-cookie` lists the names of cookies that are your login (`--login-cookie`, repeatable).
  ssoxy [says so](/reference/browsers/#when-no-cookie-looks-like-a-login) when none of the cookies it
  sends to a site looks like one; a name here counts as one for that site, so it stops.
- `env` takes the placeholders `--env` takes: `{token}`, `{url}`, `{proxy}` and `{ca}`. Keep a
  tool's own token out of the file, which may end up in a public repository; the tool still reads it
  from its config or your environment.
- `method` is `--method`: where ssoxy gets the site's session from, and `browser` is the browser
  the session is in. Some keys are for one method only:
  `profile` for `cookies`, and `capture` for the capture method, an object that holds `attach`,
  `launch`, `url`, `timeout` and `user-data-dir`, the flags `--attach`, `--launch`, `--capture-url`,
  `--capture-timeout` and `--user-data-dir`. A site that has one its method doesn't take is an
  error; one at the top of the file applies only to the sites whose method takes it. The same goes
  for a `browser` the extension doesn't run in, such as `firefox`, at the top of the file.
- A setting that turns something off is written the positive way: `"xhr-header": false` is
  `--no-xhr-header` (no `X-Requested-With: XMLHttpRequest` on upstream requests), and
  `"rewrite": false` is `--no-rewrite`.
- `command` is what `run <site>` runs when no `--` follows, by default the site's name. Its program
  is a name on `PATH`, a full path, or a path under `~/`. ssoxy refuses another relative path, which
  would run a different program in each directory you call it from.
- `web` is the `method`, `browser` and `render` of `ssoxy web` (`--method`, `--browser` and
  `--render`), apart from the sites: `"web": {"method": "extension", "browser": "brave"}` reads your
  session through the extension in Brave, and loads web pages there, while `run`, `mcp` and the
  shims keep the top-level values. A key `web` leaves out is the top-level one, and then the
  default. Without it, `ssoxy web` takes the top-level `method` and `browser`, as before. `method`
  and `browser` say where the session is. `render` says which browser ssoxy starts to load the
  pages, as in `"web": {"method": "cookies", "browser": "chrome", "render": "brave"}`, which reads
  Chrome's cookie store and loads the pages in Brave. Under `extension` it makes ssoxy read the
  session through the extension and load the pages in that browser, not in your own. See
  [Which browser loads the pages](/web/browsers/). `"quiet": false` turns
  off [the quiet fetch](/web/browsers/#the-quiet-fetch), which `cookies` and `capture` try before
  ssoxy's own browser starts, and, under `extension`, the
  [look before a tab that keeps files out of your downloads](/web/browsers/#files-never-open-in-your-browser)
  and the whole
  [read with no session](/web/browsers/#sites-you-havent-allowed-in-the-extension) of a site you
  haven't allowed (default `true`). `"extensions"` lists folders of unpacked browser extensions
  that ssoxy loads into its own browser, such as an ad blocker: see
  [Extensions in ssoxy's own browser](/web/browsers/#extensions-in-ssoxys-own-browser), where
  the risk is said. `"settings"` holds the values an
  [API tool](/web/api-tools/) asks for, by the entry's id and the setting's name:
  `"web": {"settings": {"google-home": {"key": "AIza…"}}}`. ssoxy reads it at each call, and the
  dashboard never shows it.
- `allow` is the list of hosts that may use your session: see [Allowed sites](#allowed-sites).
- `limits` makes a host read-only or scopes it to paths: see [Limits](#limits).
- `reload` is `true` by default: a running `ssoxy mcp` takes up a changed
  config file, or a new ssoxy on disk, by itself, as
  [Replacing ssoxy or its config while a server runs](/concepts/how-it-works/#replacing-ssoxy-or-its-config-while-a-server-runs)
  says. `false` leaves a server as it started until its host restarts it, and stops the swaps of a
  running server at once. A server that started with `false` has nothing to switch back on: restart
  it after you set `true`. `SSOXY_RELOAD=0` does the same from the environment, for the servers
  that start with it.
- `hook` sets what the [agent plugin's hook](/guides/agent-plugin/) stops: `"fetch": false` leaves the
  host's own page fetch alone, and `"search": true` sends its web search to ssoxy too.
- `log` sets what ssoxy keeps in [its local log](/reference/log/#settings): `"enabled": false` stops
  writing to it, and `"keep-days": 30` ages lines out.
- `lang` is the language ssoxy's own browser asks sites for in `ssoxy web`, such as `pt-BR`: see
  [Which browser loads the pages](/web/browsers/).
- `points-value` says what 1,000 points or miles of each program are worth in reais, as Brazil
  quotes them, by the program's name as the cashback site writes it: `{"Livelo": 35, "Smiles": 18}`.
  `ssoxy web` counts a points offer at that value when it prices results after cashback: see
  [Prices after cashback](/web/#prices-after-cashback). A program not listed counts for nothing,
  and a value of 0 or less is an error.
- Config keys are written in kebab-case, because they are flags (`login-url`). Everything else
  ssoxy reads or writes in JSON, [catalog](/web/sites/) entries, recipes, the placeholders in them,
  tool arguments and outputs, ids of actions and prompts, is snake_case.

The [JSON schema](https://ssoxy.felipecrs.com/schema/v0/config.json) lists every key with its
description. `v0` is the schema's generation: a file keeps validating against the keys it was
written for.

## Allowed sites

`allow` is the one answer to "may this site use my session". `run`, `mcp`, `request` and `cookies`
read it, whichever method reads the session, and `ssoxy web` reads it for the pages it loads in its
own browser, so a site works the same everywhere or fails the same way:

```jsonc
"allow": ["grafana.example.org", "*.example.com"]
```

- A host is written as a URL writes it: `www.example.com`, or `*.example.com` for the domain and its
  subdomains. A port, capital letters, a trailing dot, or a wildcard on an IP address or over
  public suffixes (`*.com.br`, `*.co.uk`, `*.github.io`, `*.kawasaki.jp`) is refused, and the error
  says the right form: for a suffix, the site's own domain, `*.example.com.br`. A suffix named
  whole (`carrd.co`) is a host like another. `"*"` allows every host: write it
  in the file yourself, since no command adds it, and `ssoxy allow list` says so when it is there.
- `cookies` and `capture` read a site's cookies, or copy its session, only when its host is in the
  list. `extension` needs the host in the list too, and the extension's own permission for the site,
  which the browser grants from a click in the extension's popup. A site that isn't in the list
  fails with `site_not_allowed`, and the message says which one is missing.
- An agent can ask for hosts with the MCP tool [`request_access`](/web/#tools-for-ssoxy-itself):
  you answer, and a yes adds them.
- `ssoxy web`'s own browser (`cookies`, `capture`, `web.render` and `screenshot`) loads an address
  of this machine or your network only for a host in the list, so a development server needs
  `ssoxy allow add localhost`
  ([ADR 0094](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0094-pages-that-need-no-session-never-ask.md)).
- `ssoxy allow add <host>...` adds hosts and keeps your comments and layout; `ssoxy allow remove`
  takes them out (it exits 1 for a host that wasn't there), and `ssoxy allow list` prints them (`--json` for the file and the list as data). A
  URL gives its host, and a site's name in the file gives its URL's. **Always allow** in `ssoxy web`,
  and **Allow** on its card, write the list too, which also lets `ssoxy run`, `mcp`, `request` and `cookies` read that host's cookies.
- The pages `ssoxy web` loads in your own browser with the extension don't need `allow`: the
  extension's permission for the site, which only your click grants, is the one gate there, and
  [`limits`](#limits) still narrows what ssoxy may do with your session. Asking for the site in
  `allow` too would be two prompts for one site
  ([ADR 0030](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0030-extension-loads-every-page.md),
  [ADR 0040](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0040-one-allow-list.md),
  [#225](https://github.com/felipecrs/ssoxy/issues/225)). `download`, `screenshot` and `web.render`
  don't go through your browser's tabs, so they give your session only to a host in `allow`, with
  the extension too.
- In ssoxy's own browser, a [catalog](/web/sites/) entry's `session` names the hosts the entry
  uses, by default the host of its `url`, and `session_paths` limits them to some paths. That never
  gives it your session: ssoxy copies your cookies for a host only when it is in `allow`, however an
  entry, built-in or yours, names it. Until you allow it, its pages load without your session. An
  [action](/web/actions/)'s `origins` are the same kind of claim: its list reads your session only
  for a host in `allow`, and the run you confirm copies it for its own sites, for that run.
- `allow` is read when a command starts. A running `run` or `mcp --port` keeps the session it began
  with until it restarts. A running `ssoxy mcp` that your host started on
  stdio swaps itself for a new one within seconds of the change
  ([reload](/concepts/how-it-works/#replacing-ssoxy-or-its-config-while-a-server-runs)); a host
  that did not start it on stdio, or `"reload": false`, leaves it as it began.

## Limits

`allow` says which hosts get your session. `limits` says what it may do there: make a host
read-only, give it certain paths only, or both.

```jsonc
"allow": ["grafana.example.org", "gitlab.example.org"],
"limits": {
  // GET and HEAD, and POST to Grafana's data source query API
  "grafana.example.org": {"read-only": true, "post": ["/api/ds/query"]},
  // the projects API, and nothing else
  "gitlab.example.org": {"paths": ["/api/v4/projects/*"]}
}
```

| Key | What it does |
|---|---|
| `read-only` | `true`: `GET` and `HEAD` only. |
| `paths` | The only paths that get your session, apart from a `POST` to a `post` path. `/api/projects` is that path alone, `/api/projects/*` also everything below it. Default: every path. |
| `post` | Paths a `read-only` host also takes a `POST` on, written as `paths` are. That `POST` gets your session even if `paths` doesn't list the path. |

- A key is a host as `allow` writes it, or `*`. One entry counts for a host: its own, else the
  closest `*.domain`, else `*`. It replaces the wider one, it doesn't add to it: under a read-only
  `*`, a host with only `paths` takes writes. `{}` for a host lifts a wider entry.
- A limit never allows a host: it must be in `allow` too.
- A refused request never reaches the site. It gets HTTP 403, `not_permitted`, with the method and
  path, and `ssoxy request` exits 1 (22 for a `HEAD`, whose answer has no body).
- `run`, shims, `mcp`, `request` and API tools are checked request by request. `ssoxy web` checks
  the pages it opens, and runs no [action](/web/actions/) on a narrowed host. On a host with
  `paths` it also asks a page for nothing more: no `web probe --request`, a search reads the
  page's HTML instead of replaying its request, a redrawn JSON or text response isn't asked for
  again, and a product's variants aren't read from its script request.
- Loading a login page sends your session there, so ssoxy opens one by itself only where the limit
  lets a `GET` through. Elsewhere it gives you the address to open. To have it opened, list its
  path in `paths`. The button on ssoxy's sign-in page or card still opens it: that click is yours.
- An MCP server takes every message as a `POST`, so `ssoxy mcp` on a read-only host needs the
  server's endpoint in `post`: `{"read-only": true, "post": ["/mcp"]}`. That lets every tool of
  the server through. Without it every call is refused. The `DELETE` that ends an MCP session is
  refused either way, so the server has to expire it.
- Only you write `limits`: no `ssoxy` command does. Like `allow`, it is read when a command
  starts: restart a running `run` or `mcp --port`.
- A key ssoxy doesn't know inside an entry is an error. A misspelled `limits` only warns, as any
  unknown top-level key does, and an older ssoxy that shares the file warns and enforces nothing.

[What read-only doesn't cover](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#read-only-hosts-and-paths)
says where a site can still be changed.

## Precedence

A flag you type wins over the file, and so do `SSOXY_ASK`, `SSOXY_NOTIFY` and `SSOXY_QUIET`. A
variable you set with `--env` replaces the site's of that name. A site's own value wins over the
defaults at the top: `method`, `browser`, `ask`, `notify` and `quiet`. For `ssoxy web`, `--method`
and `--browser` win over `web`, which wins over the top-level `method` and `browser`, and `--render`
wins over `web.render`, which has no top-level key; there is no environment variable for any of
them, and the sites never read `web`.

## Format

It is JSON with comments and trailing commas. Editors check it against the schema `$schema` names.
ssoxy stops at a wrong value and says where, and skips a key it doesn't know with a warning (a quiet
shim keeps it to itself): on another machine, a newer ssoxy may have added it. When the key is one
an earlier version had, the warning says what it is now: `webtools.allow` is `allow`,
`webtools.lang` is `lang`, a site's `no-xhr-header` is `"xhr-header": false`, `no-rewrite` is
`"rewrite": false`, and `attach`, `launch`, `user-data-dir`, `capture-url` and `timeout` are in
`capture`.

JSONC stays the format, rather than YAML: see [ADR 0041](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0041-config-stays-jsonc.md).

## In your dotfiles

The file can be a link into your dotfiles repository. ssoxy writes it only for `shim add`,
`shim remove`, `allow add`, `allow remove` and **Always allow**, changes only the member they add
or remove, keeps your comments and layout, and
writes through the link. A link to nothing, such as a repository you haven't cloned yet, stops ssoxy
with an error instead of passing for an empty file. Nothing in it is tied to one machine;
`shim sync` makes the shims on a new one.

On Windows a symbolic link needs Developer Mode. Without it, link the folder with a junction
(`mklink /J %USERPROFILE%\.config\ssoxy <repository>\ssoxy`) or set `SSOXY_CONFIG` to the file in
your repository.

## Where it is

`XDG_CONFIG_HOME` moves it to `$XDG_CONFIG_HOME/ssoxy/config.jsonc`, `SSOXY_HOME` to
`$SSOXY_HOME/config.jsonc`, and `SSOXY_CONFIG` names another file. `SSOXY_CONFIG` and `SSOXY_HOME`
must be full paths.

See [ADR 0015](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0015-config-file.md).

## The data folder

Everything else ssoxy writes is in one folder, `ssoxy` in the OS's local data folder
(`%LOCALAPPDATA%\ssoxy` on Windows, `~/.local/share/ssoxy` on Linux and macOS), or `SSOXY_HOME`:

| In the folder | What it is |
|---------------|------------|
| `extension/` | The extension that `ssoxy setup --unpacked` writes for you to load in the browser |
| `hosts/` | The browsers' native messaging host manifests, on Windows, where the registry points at them |
| `shims/`, `binaries.json` | The [shims](/guides/cli-shims/) and the ssoxy each runs |
| `state/` | Which login pages ssoxy opened lately, the screen lock of the `capture` method, the tokens `ssoxy mcp --port` gave a host, and the calls the [agent plugin's hook](/guides/agent-plugin/) stopped in the last ten minutes, by a hash, so that a second try goes through |
| `webtools/` | What `ssoxy web actions` remembers: the actions it ran, and what it showed you as new |
| `config.lock` | Held while a command changes the config file or the shims |

Move it, and the browser still points at the old unpacked extension: run `ssoxy setup --browser
<browser> --unpacked` again and load the new folder. `ssoxy uninstall` removes the registration
and the extension's files, so delete the folder by hand to remove the rest. To see everything a command would
write before it does, pass it `--dry-run`: `setup`, `uninstall` and `shim sync` take it.

## Environment variables

| Variable | What it does |
|----------|--------------|
| `SSOXY_CONFIG` | The config file to read, as a full path. |
| `SSOXY_HOME` | A full path to a folder for all of ssoxy's own files: `config.jsonc` (unless `SSOXY_CONFIG` names one) and the [data folder's](#the-data-folder) files, such as [the log](/reference/log/). By default those are in `ssoxy` in the OS's local data folder (`~/.local/share` on macOS). |
| `XDG_CONFIG_HOME` | Moves the config file to `$XDG_CONFIG_HOME/ssoxy/config.jsonc`. |
| `SSOXY_ASK` | `--ask`: `never` (or `off`, `false`, `0`) turns [dialogs](/reference/dialogs-and-notifications/#dialogs) off. |
| `SSOXY_NOTIFY` | `--notify`: `never` (or `off`, `false`, `0`) turns [notifications](/reference/dialogs-and-notifications/#notifications) off. |
| `SSOXY_QUIET` | `0` makes a shim say when it reads your session and how many cookies it sends. |
| `SSOXY_RELOAD` | `0` (or `off`, `false`, `no`) keeps `ssoxy mcp` from [reloading](/concepts/how-it-works/#replacing-ssoxy-or-its-config-while-a-server-runs) when the config or ssoxy changes. |
| `SSOXY_BROWSER_PATH` | The browser's executable, for a browser installed where ssoxy doesn't look. |
| `SSOXY_SHIM_BYPASS` | `1` runs a shimmed tool without ssoxy. |
| `SSOXY_WEB_DUMP` | A folder where `ssoxy web` writes each refused page, for debugging ([When a site says no](/web/errors/)). |
| `CI` | When set, dialogs and notifications are off unless `--ask always` or `--notify always`. |
