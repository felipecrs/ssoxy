# Run ssoxy under MCPProxy

[MCPProxy](https://mcpproxy.app) keeps your MCP servers running in the background and gives your
agents one endpoint for all of them. ssoxy runs there as a stdio server, but mcpproxy does three
things that get in its way unless you set the server up for them: it may run servers in Docker, it
passes them only part of your environment, and it looks commands up its own way.

Tested with mcpproxy 0.76.0 and ssoxy 0.4.1, with the flags that version took; the recipes as
written need ssoxy 0.5.0 or later.

## Set it up

1. Install the method with mise, as in [Install](../README.md#install). Use `-g`: mcpproxy doesn't
   start servers in your project folders, so a project's `mise.toml` doesn't apply.

   On macOS and Linux, use `ssoxy-cookies`:

   ```sh
   mise use -g packslip:github.com/felipecrs/ssoxy/ssoxy-cookies
   ```

   On Windows, use `ssoxy-extension`. `ssoxy-cookies` can't read Chrome's or Edge's cookies there,
   and reads other browsers only while they're closed
   ([Supported browsers](../README.md#supported-browsers)). The extension reads them from the
   running browser. Install it, then set it up once as in
   [Set up the extension method](../README.md#set-up-the-extension-method):

   ```sh
   mise use -g packslip:github.com/felipecrs/ssoxy/ssoxy-extension
   ```

   The tray starts mcpproxy when you sign in to Windows, usually before your browser. The server
   starts anyway, and its tool calls fail with `could not reach the ssoxy browser extension` until
   you start the browser. The next call after that works, with no restart. An `mcp` server starts
   with no tools instead, as when it starts logged out, and lists them once the browser is up (see
   [Logging in and expiry](#logging-in-and-expiry)).

2. Check that mcpproxy can find the command, as described in
   [Finding the command](#finding-the-command).

3. Add the server to `mcp_config.json`: `~/.mcpproxy/mcp_config.json`, or
   `%USERPROFILE%\.mcpproxy\mcp_config.json` on Windows. mcpproxy picks up the change without a
   restart. These entries wrap Grafana's MCP server, as in the
   [Grafana recipe](mcp-servers/grafana.md).

   On Linux, the `env` block lets ssoxy open the login page on your screen. Keep only the variables
   that `env | grep -E '^(DISPLAY|WAYLAND_DISPLAY|XAUTHORITY)='` prints in your desktop session (see
   [Environment](#environment)). On macOS, leave `env` out.

   ```json
   {
     "mcpServers": [
       {
         "name": "grafana",
         "protocol": "stdio",
         "command": "ssoxy-cookies",
         "args": [
           "run", "https://grafana.example.org", "--mcp", "--browser", "chrome",
           "--env", "GRAFANA_SERVICE_ACCOUNT_TOKEN={token}",
           "--env", "GRAFANA_URL={url}", "--",
           "mise", "x", "github:grafana/mcp-grafana", "--", "mcp-grafana"
         ],
         "env": {
           "DISPLAY": "${env:DISPLAY}",
           "WAYLAND_DISPLAY": "${env:WAYLAND_DISPLAY}",
           "XAUTHORITY": "${env:XAUTHORITY}"
         },
         "isolation": { "mode": "none" },
         "enabled": true
       }
     ]
   }
   ```

   On Windows, `ssoxy-extension` takes the same arguments without `--browser`, since it reads the
   browser the extension runs in:

   ```json
   {
     "mcpServers": [
       {
         "name": "grafana",
         "protocol": "stdio",
         "command": "ssoxy-extension",
         "args": [
           "run", "https://grafana.example.org", "--mcp",
           "--env", "GRAFANA_SERVICE_ACCOUNT_TOKEN={token}",
           "--env", "GRAFANA_URL={url}", "--",
           "mise", "x", "github:grafana/mcp-grafana", "--", "mcp-grafana"
         ],
         "isolation": { "mode": "none" },
         "enabled": true
       }
     ]
   }
   ```

   For a [remote MCP server](../README.md#remote-mcp-servers), the arguments are
   `["mcp", "https://app.example.org/mcp", "--browser", "chrome"]`; leave out `--browser chrome`
   for `ssoxy-extension`. Once mcpproxy handles sign-in requests
   ([smart-mcp-proxy/mcpproxy-go#2134](https://github.com/smart-mcp-proxy/mcpproxy-go/pull/2134)),
   add `"client_features": ["elicitation"]` to its entry, so that mcpproxy shows ssoxy's sign-in
   page itself (see [Signing in from mcpproxy](#signing-in-from-mcpproxy)).

   <!-- TODO: drop "Once mcpproxy handles sign-in requests" once https://github.com/smart-mcp-proxy/mcpproxy-go/pull/2134 is merged and released, and name that version. -->

4. Approve the server. mcpproxy quarantines a server it first finds in the config file
   ([Security quarantine](https://docs.mcpproxy.app/features/security-quarantine/)).
   `mcpproxy review approve grafana --yes` approves the tools marked read-only whose scan came back
   clean and keeps the others blocked; add `--all` to approve every tool, or pick them in the Web
   UI. For a server you wrote yourself, `"quarantined": false` in its entry skips this step. A
   quarantined server still starts for a second while mcpproxy lists its tools for review, so ssoxy
   reads your session then, and opens the login page if it finds none.

`"isolation": { "mode": "none" }` keeps the server out of Docker. When Docker is running, a fresh
mcpproxy install turns on Docker isolation for every stdio server
([Security isolation](https://docs.mcpproxy.app/features/docker-isolation/)). ssoxy needs your
browser and has to open the login page in it, and a container has neither. The container image
doesn't have ssoxy either, so the server never starts.

## Finding the command

On Windows, mcpproxy starts servers with `cmd /c`, or with `$SHELL -l -c` when `SHELL` is set, as
it is in Git Bash. It adds your user and system `Path` from the registry to its own `PATH`, unless
its `PATH` already has Docker Desktop's `resources\bin` folder; then it keeps the `PATH` it started
with. Add mise's shims folder, `%LOCALAPPDATA%\mise\shims`, to your user `Path` yourself: mise's
Windows setup asks you to for programs that don't run PowerShell
([mise: Shims](https://mise.jdx.dev/dev-tools/shims.html)). The example's `mise x` also needs
`mise.exe` on `Path`. mise's PowerShell installer, winget and Scoop put it there; after a manual
install, add its folder yourself
([Installing mise](https://mise.jdx.dev/installing-mise.html#windows)). If mcpproxy still doesn't
find the command, quit the tray and start it again, so that it picks up your current `Path`.

On macOS and Linux, mcpproxy runs the command through your login shell, `$SHELL -l -c`. A login shell
reads `~/.zprofile` (zsh) or `~/.bash_profile` or `~/.profile` (bash), but not `~/.zshrc` or
`~/.bashrc`, so `mise activate` in `~/.zshrc` doesn't reach mcpproxy. mise's docs recommend shims in
the login profile for programs that don't start from your terminal. Call mise by its full path
there, since its folder may not be on the login shell's `PATH` yet: `~/.local/bin/mise` is where
mise's install script puts it, and `command -v mise` prints yours. The line then adds that folder
to `PATH` as well, which the example's `mise x` needs.

```sh
echo 'eval "$($HOME/.local/bin/mise activate zsh --shims)"' >> ~/.zprofile
```

For bash, write `bash` and use `~/.bash_profile`, or `~/.profile` if that's the file you have. Then
check what a login shell finds, starting from an environment as empty as a service's:

```sh
env -i HOME="$HOME" "$SHELL" -l -c 'command -v ssoxy-cookies mise'
```

It should print both paths: the example also runs mise, to start mcp-grafana. If `ssoxy-cookies` is
missing, the server fails at start, and its log has `ssoxy-cookies: command not found` (bash) or
`command not found: ssoxy-cookies` (zsh).

## Environment

mcpproxy gives a server only a short list of your environment variables: `PATH`, `HOME`, the temp
and locale variables, and a few more for each OS
([Environment configuration](https://github.com/smart-mcp-proxy/mcpproxy-go/blob/main/docs/configuration.md#environment-configuration)).
Pass anything else in the server's `env`. `${env:NAME}` copies a variable from mcpproxy's own
environment. When that variable isn't set, mcpproxy logs `Failed to resolve secret reference` and
starts the server anyway, with the text `${env:NAME}` as the value, which breaks whatever reads it.
List only the variables you have.

| Variable | What happens without it |
| --- | --- |
| `DISPLAY`, `WAYLAND_DISPLAY`, `XAUTHORITY` (Linux) | The browser ssoxy starts for the login page can't open a window. GDM and SDDM keep the X authority file somewhere other than `~/.Xauthority`, so `XAUTHORITY` matters there. |
| `DBUS_SESSION_BUS_ADDRESS` (Linux) | Notifications use `$XDG_RUNTIME_DIR/bus`, the usual address on systemd desktops, and so does `ssoxy-cookies` when it reads Chrome's cookie key from Secret Service or KWallet. If your session bus is elsewhere, pass it, or ssoxy can't decrypt Chrome's cookies. |
| `MISE_DATA_DIR` and other `MISE_*` | mise looks in its default folders, and runs whatever version of ssoxy it finds there, or none. |
| `SSOXY_NOTIFY` | ssoxy keeps its default, notifications on. To turn them off, add `--notify never` to `args`. |
| `HTTPS_PROXY` and the other proxy variables | mcpproxy forwards them only with `"forward_proxy_env": true` in its config, and then strips any `user:password@` from them. For a proxy that needs a password, set `HTTPS_PROXY` in the server's `env`. |

## Logging in and expiry

What you see depends on how ssoxy runs the server. Times are from the lab, on Linux with
`ssoxy-cookies` and headless Chromium.

| | `run` (ssoxy in front of a local server) | `mcp` (ssoxy in front of a remote server) |
| --- | --- | --- |
| Start, logged in | Ready about 1 second after mcpproxy starts. | Ready in under a second, with its tools listed by 3 seconds. |
| Start, logged out | Ready, with all its tools. ssoxy opens the login page and a dialog that asks you to sign in, then click Continue, or notifies you where no dialog can show. Calls answer that you must log in. | Ready, with no tools until you sign in. ssoxy opens the login page and a dialog, or notifies you, as for `run`, and mcpproxy can show its own sign-in page too (see [Signing in from mcpproxy](#signing-in-from-mcpproxy)). |
| Session expires while running | Stays ready. Calls answer, within 0.05 seconds, that the session expired and where to log in. | Stays ready. Calls fail with a message that says where to sign in. |
| After you log in | The next call works, with no restart. | The next call works. If it started logged out, its tools are listed within a few seconds, or up to about 30 seconds when you sign in minutes later: ssoxy tells mcpproxy that they changed. |

Where ssoxy can show a dialog, it asks you to sign in there, and Continue reads your session at
once.

With `ssoxy-cookies`, Chrome writes a new cookie to disk about 30 seconds after you log in, and
ssoxy reads it from disk, so calls keep answering "log in" for those 30 seconds (see
[the Grafana recipe](mcp-servers/grafana.md#the-first-30-seconds-after-you-log-in)).
`ssoxy-extension` reads the browser's cookies as they are, so the next call works once you've
logged in.

- An `mcp` server that starts logged out answers mcpproxy's `initialize` itself, so its start
  doesn't fail. Once you've signed in, ssoxy starts the remote server's session and tells mcpproxy
  that the tools changed. In a Windows lab, they were listed 1.5 seconds after the sign-in. Before,
  the start failed, and the server connected only at mcpproxy's next retry: 38 seconds later in the
  lab, and up to about 5 minutes.
- mcpproxy pings each server every 30 seconds. The `mcp` server answers the ping itself, so a
  server nobody uses doesn't read your session or open the login page. mcpproxy also retries a
  failed tool listing every 30 seconds. An `mcp` server that started logged out answers those
  itself until you've signed in, so they don't reopen the login page.
- On macOS, `ssoxy-cookies` reads the browser's cookie key from the Keychain, and macOS asks you
  to allow it ([macOS Keychain prompts](../SECURITY.md#macos-keychain-prompts)). The prompt also
  comes up when mcpproxy starts the server in the background, as it does to list the tools of a
  quarantined server. If you leave it open longer than the 30 seconds mcpproxy gives a server to
  start, the start fails; restart the server once you've answered.
- `ssoxy-extension` opens the login page in your default browser. Log in in the browser that runs
  the extension; if that isn't your default browser, open the address from the notification there.
- On Windows, mcpproxy ends a server's whole process tree when it stops or restarts the server. A
  browser that ssoxy started for the login page, because it wasn't running yet, closes with it.
  With `ssoxy-extension` the browser is already running, so the page opens as a tab and stays.
- When several ssoxy servers find the session missing at once, you get one login page and one
  notification.

## Signing in from mcpproxy

<!-- TODO: drop "Once mcpproxy handles…" once https://github.com/smart-mcp-proxy/mcpproxy-go/pull/2134 is merged and released, and name that version. -->

An `mcp` server that needs you to sign in tells mcpproxy so, with a link to a sign-in page that
ssoxy serves on `127.0.0.1`. The page opens the site's login in the browser ssoxy reads, with the
method's steps, and says when ssoxy has your session. Once mcpproxy handles these requests
([smart-mcp-proxy/mcpproxy-go#2134](https://github.com/smart-mcp-proxy/mcpproxy-go/pull/2134)), it
shows the server as "Sign-in required", and its Sign in action opens that page. The server is
connected again, tools included, about 5 seconds after you sign in. ssoxy checks for your session
less often the longer it waits, at most every 30 seconds, so a sign-in minutes later can take up to
about 30 seconds to show.

With `"client_features": ["elicitation"]` in the server's entry, mcpproxy also tells ssoxy that it
shows such pages, and ssoxy opens no login page, dialog or notification for that server's tool
calls. At start and for a tool listing, ssoxy still asks you itself, since other hosts, such as
Claude Code, don't show a refused listing. mcpproxy lists the tools again right after a refused
call, so either way you get both: mcpproxy's "Sign-in required" and ssoxy's own prompt. Both lead
to the same sign-in.

A tool call made while you're signed out fails with `URL elicitation required` in mcpproxy's
answer to your agent, which doesn't name the page; sign in from mcpproxy, then call again.

## A remote server over HTTP

For a [remote MCP server](../README.md#remote-mcp-servers-over-http), you can also run ssoxy with
`serve` and add it to mcpproxy as an HTTP server. mcpproxy then handles the sign-in itself: a
signed-out start shows "Sign-in required" instead of failing and retrying.

1. Add the server to `mcp_config.json` with both its `url` and the `command` that serves it, so
   mcpproxy starts `serve`, waits for the port, connects, and stops `serve` with the server:

   ```json
   {
     "mcpServers": [
       {
         "name": "app",
         "protocol": "http",
         "url": "http://127.0.0.1:8931/mcp",
         "command": "ssoxy-cookies",
         "args": ["serve", "https://app.example.org/mcp", "--port", "8931", "--browser", "chrome"],
         "isolation": { "mode": "none" },
         "enabled": true
       }
     ]
   }
   ```

   The port in `url` and in `--port` must match. [Finding the command](#finding-the-command) and
   [Environment](#environment) apply as for a stdio server, and `isolation` keeps `serve` out of
   Docker, where it can't read your browser.

   <!-- TODO: drop this note once https://github.com/smart-mcp-proxy/mcpproxy-go/pull/2136 is merged and released, and name that version. -->
   No mcpproxy release starts a `command` for an HTTP `url` yet
   ([smart-mcp-proxy/mcpproxy-go#2136](https://github.com/smart-mcp-proxy/mcpproxy-go/pull/2136)).
   Until then, leave `command`, `args` and `isolation` out, and start `serve` yourself, in a
   terminal or as a program that starts when you sign in:

   ```sh
   ssoxy-cookies serve https://app.example.org/mcp --port 8931 --browser chrome
   ```

2. While you're signed out, mcpproxy shows the server as "Sign-in required". Sign in from the tray,
   the Web UI or `mcpproxy auth login --server=app`. The page that opens takes you through logging
   in to the site and then asks you to let mcpproxy in.

When the session ends at the site, the next call fails with an authentication error and the server
shows "Sign-in required" again. `serve` keeps the tokens it gave mcpproxy, so restarting `serve` or
mcpproxy, or editing the server's entry, doesn't sign you out. Tested with private mcpproxy builds of
that pull request and of v0.74.0-dev against a test server, not a real site.

## Troubleshooting

`mcpproxy upstream list` shows each server's state. `mcpproxy upstream logs grafana` shows the
server's log, with every line ssoxy writes to stderr; they start with `ssoxy:`. The log is the file
`server-<name>.log` in mcpproxy's log folder: `~/Library/Logs/mcpproxy/` on macOS,
`%LOCALAPPDATA%\mcpproxy\logs\` on Windows, `~/.local/state/mcpproxy/logs/` on Linux
([Logging](https://docs.mcpproxy.app/logging/)). The error mcpproxy shows can leave out the line
that explains it, such as `command not found`, so read the log too.

| The log or error says | Fix |
| --- | --- |
| `ssoxy-cookies: command not found` or `command not found: ssoxy-cookies`, or on Windows `'ssoxy-extension' is not recognized` | [Finding the command](#finding-the-command) |
| `exec ssoxy-cookies failed: No such file or directory`, or the same for `ssoxy-extension` | Add `"isolation": { "mode": "none" }`. |
| `mise ERROR No version is set for shim`, or `is not provided by the active` | Install with `mise use -g`, and pass your `MISE_*` variables in `env`. |
| `Failed to resolve secret reference` (in mcpproxy's own log, `main.log`) | A variable named in the server's `env` isn't set where mcpproxy runs. Remove it from `env`. |
| `could not reach the ssoxy browser extension` | Start the browser that has the extension, then retry. |
| `ssoxy: the session for … expired; log in at …` | Log in at that address in the browser ssoxy reads, then wait about 30 seconds with `ssoxy-cookies`. |
| `ssoxy: port 8931 on 127.0.0.1 is in use` | Another program, maybe another `serve`, has that port. Stop it, or pick another port in both `url` and `--port`. |

Restart a server from the tray or the Web UI, or with `mcpproxy upstream restart grafana`. mcpproxy
gives a server 30 seconds to start, which `init_timeout` in the server's entry can raise, and a tool
call 2 minutes, which only the top-level `call_tool_timeout` sets.
