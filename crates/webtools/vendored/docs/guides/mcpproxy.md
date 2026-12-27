---
title: "Run ssoxy under MCPProxy"
description: "Keep ssoxy-wrapped MCP servers running in the background under MCPProxy: the settings it needs."
sidebar:
  order: 6
  label: "MCPProxy"
---

[MCPProxy](https://mcpproxy.app) keeps your MCP servers running in the background and gives your
agents one endpoint for all of them. ssoxy runs there as a stdio server, but mcpproxy does three
things that get in its way unless you set the server up for them: it may run servers in Docker, it
passes them only part of your environment, and it looks commands up its own way.

Tested with mcpproxy 0.76.0.

## Set it up

1. Install ssoxy with mise, as in [Install](/getting-started/install/). Use `-g`: mcpproxy doesn't
   start servers in your project folders, so a project's `mise.toml` doesn't apply.

   ```sh
   mise use -g packslip:github.com/felipecrs/ssoxy
   ```

   ssoxy uses the extension method, which reads the cookies from the running browser. Set it up
   once as in [Set up the extension](/getting-started/extension/).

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
   [Grafana recipe](/recipes/mcp-servers/grafana/).

   Allow the site once, so ssoxy may use your session there: `ssoxy allow add grafana.example.org`
   ([why](/guides/connect-a-tool/)). Without it the server's start fails with `site_not_allowed`.

   On Linux, the `env` block lets ssoxy open the login page on your screen. Keep only the variables
   that `echo "$DISPLAY" "$WAYLAND_DISPLAY" "$XAUTHORITY"` shows a value for in your desktop
   session (see [Environment](#environment)). On macOS and Windows, leave `env` out.

   ```json
   {
     "mcpServers": [
       {
         "name": "grafana",
         "protocol": "stdio",
         "command": "ssoxy",
         "args": [
           "run", "https://grafana.example.org", "--mcp",
           "--env", "GRAFANA_SERVICE_ACCOUNT_TOKEN={token}",
           "--env", "GRAFANA_URL={url}", "--", "mcp-grafana"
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

   For a [remote MCP server](/guides/remote-mcp/), the arguments are
   `["mcp", "https://app.example.org/mcp"]`, and the site to allow is `app.example.org`. mcpproxy doesn't handle sign-in requests yet
   ([smart-mcp-proxy/mcpproxy-go#2134](https://github.com/smart-mcp-proxy/mcpproxy-go/pull/2134)).
   When it does, add `"client_features": ["elicitation"]` to the entry, so that mcpproxy shows ssoxy's
   sign-in page itself (see [Signing in from mcpproxy](#signing-in-from-mcpproxy)).

   <!-- TODO: say which mcpproxy version handles sign-in requests, and drop "doesn't handle sign-in requests yet", once https://github.com/smart-mcp-proxy/mcpproxy-go/pull/2134 is merged and released. -->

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

mcpproxy starts servers without your terminal's `PATH`, so both `ssoxy` and the tool after `--`,
`mcp-grafana` here, must be on the `PATH` it builds. Install the tool once, globally, and put
mise's shims on the system `PATH`, as [Install the tools ssoxy runs](/guides/install-tools/)
describes for each OS. What is particular to mcpproxy:

- On Windows, mcpproxy starts servers with `cmd /c`, or with `$SHELL -l -c` when `SHELL` is set, as
  it is in Git Bash. It adds your user and system `Path` from the registry to its own `PATH`,
  unless its `PATH` already has Docker Desktop's `resources\bin` folder; then it keeps the `PATH`
  it started with. Quit the tray and start it again after you change your `Path`, so that it picks
  up the new one.
- On macOS and Linux, mcpproxy runs the command through your login shell, `$SHELL -l -c`, so the
  shims line goes in the login profile, as the guide shows. Check what a login shell finds,
  starting from an environment as empty as a service's:

  ```sh
  env -i HOME="$HOME" "$SHELL" -l -c 'command -v ssoxy mcp-grafana'
  ```

  It should print both paths. If `ssoxy` is missing, the server fails at start, and its log has
  `ssoxy: command not found` (bash) or `command not found: ssoxy` (zsh). If the tool is missing,
  ssoxy's own line in the log says `could not find mcp-grafana`.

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
| `DISPLAY`, `WAYLAND_DISPLAY`, `XAUTHORITY` (Linux) | The browser ssoxy starts for the login page can't open a window, and the overlay card can't be drawn. GDM and SDDM keep the X authority file somewhere other than `~/.Xauthority`, so `XAUTHORITY` matters there. |
| `DBUS_SESSION_BUS_ADDRESS` (Linux) | The cookies method uses `$XDG_RUNTIME_DIR/bus`, the usual address on systemd desktops, when it reads Chrome's cookie key from Secret Service or KWallet. If your session bus is elsewhere, pass it, or ssoxy can't decrypt Chrome's cookies. |
| `MISE_DATA_DIR` and other `MISE_*` | mise looks in its default folders, and runs whatever version of ssoxy it finds there, or none. |
| `SSOXY_NOTIFY` | ssoxy keeps its default, the overlay card on. To turn it off, add `--notify never` to `args`. |
| `HTTPS_PROXY` and the other proxy variables | mcpproxy forwards them only with `"forward_proxy_env": true` in its config, and then strips any `user:password@` from them. For a proxy that needs a password, set `HTTPS_PROXY` in the server's `env`. |

## Logging in and expiry

What you see depends on how ssoxy runs the server. Times are from the lab, on Linux with
the cookies method and headless Chromium.

| | `run` (ssoxy in front of a local server) | `mcp` (ssoxy in front of a remote server) |
| --- | --- | --- |
| Start, logged in | Ready about 1 second after mcpproxy starts. | Ready in under a second, with its tools listed by 3 seconds. |
| Start, logged out | Ready, with all its tools. ssoxy opens the login page and a dialog that asks you to sign in, then click Continue, or notifies you where no dialog can show. Calls answer that you must log in. | Ready, with no tools until you sign in. ssoxy opens the login page and a dialog, or notifies you, as for `run`, and mcpproxy can show its own sign-in page too (see [Signing in from mcpproxy](#signing-in-from-mcpproxy)). |
| Session expires while running | Stays ready. Calls answer, within 0.05 seconds, that the session expired and where to log in. | Stays ready. Calls fail with a message that says where to sign in. |
| After you log in | The next call works, with no restart. | The next call works. If it started logged out, its tools are listed within a few seconds, or up to about 30 seconds when you sign in minutes later: ssoxy tells mcpproxy that they changed. |

Where ssoxy can show a dialog, it asks you to sign in there, and Continue reads your session at
once.

An app can lose its own session while the single sign-on in front of it still lets requests
through. The app then answers a call with a redirect to its login page, and the server would take
the page for the answer and fail on the HTML. ssoxy counts that redirect as an expired session when
the server asks for JSON, or, with `--mcp`, for no type in particular, as some of mcp-grafana's
calls do, so the call answers as above. Without `--mcp`, a server that asks for no type gets the
login page, and ssoxy prints a line to stderr that says so (see
[what counts as an expired session](/concepts/how-it-works/#what-counts-as-an-expired-session)).

With the cookies method, Chrome writes a new cookie to disk about 30 seconds after you log in, and
ssoxy reads it from disk, so calls keep answering "log in" for those 30 seconds (see
[the Grafana recipe](/recipes/mcp-servers/grafana/#the-first-30-seconds-after-you-log-in)).
The extension method reads the browser's cookies as they are, so the next call works once you've
logged in.

- An `mcp` server that starts logged out answers mcpproxy's `initialize` itself, so its start
  doesn't fail. Once you've signed in, ssoxy starts the remote server's session and tells mcpproxy
  that the tools changed. In a Windows lab, they were listed 1.5 seconds after the sign-in.
- mcpproxy pings each server every 30 seconds. The `mcp` server answers the ping itself, so a
  server nobody uses doesn't read your session or open the login page. mcpproxy also retries a
  failed tool listing every 30 seconds. An `mcp` server that started logged out answers those
  itself until you've signed in, so they don't reopen the login page.
- On macOS, the cookies method reads the browser's cookie key from the Keychain, and macOS asks you
  to allow it ([macOS Keychain prompts](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#macos-keychain-prompts)). The prompt also
  comes up when mcpproxy starts the server in the background, as it does to list the tools of a
  quarantined server. If you leave it open longer than the 30 seconds mcpproxy gives a server to
  start, the start fails; restart the server once you've answered.
- The extension method opens the login page, and the card's **Open browser** button, in the browser
  that runs the extension: the one `browser` names in the config file, or `--browser`. Without
  either, it opens your default browser: log in in the one that runs the extension, and if that isn't
  the default, open the address from the card there.
- On Windows, mcpproxy ends a server's whole process tree when it stops or restarts the server. A
  browser that ssoxy started for the login page, because it wasn't running yet, closes with it.
  With the extension method the browser is already running, so the page opens as a tab and stays.
- When several ssoxy servers find the session missing at once, you get one login page and one
  card.

## Signing in from mcpproxy

<!-- TODO: say which mcpproxy version handles sign-in requests, and drop "doesn't handle these requests yet", once https://github.com/smart-mcp-proxy/mcpproxy-go/pull/2134 is merged and released. -->

An `mcp` server that needs you to sign in tells mcpproxy so, with a link to a sign-in page that
ssoxy serves on `127.0.0.1`. The page opens the site's login in the browser ssoxy reads, with the
method's steps, and says when ssoxy has your session. mcpproxy doesn't handle these requests yet
([smart-mcp-proxy/mcpproxy-go#2134](https://github.com/smart-mcp-proxy/mcpproxy-go/pull/2134)).
When it does, it will show the server as "Sign-in required", and its Sign in action will open that
page. The server is
connected again, tools included, about 5 seconds after you sign in. ssoxy checks for your session
less often the longer it waits, at most every 30 seconds, so a sign-in minutes later can take up to
about 30 seconds to show.

With `"client_features": ["elicitation"]` in the server's entry, mcpproxy also tells ssoxy that it
shows such pages, and ssoxy opens no login page, dialog or card for that server's tool
calls. At start and for a tool listing, ssoxy still asks you itself, since other hosts, such as
Claude Code, don't show a refused listing. mcpproxy lists the tools again right after a refused
call, so either way you get both: mcpproxy's "Sign-in required" and ssoxy's own prompt. Both lead
to the same sign-in.

A tool call made while you're signed out fails with `URL elicitation required` in mcpproxy's
answer to your agent, which doesn't name the page; sign in from mcpproxy, then call again.

## A remote server over HTTP

For a [remote MCP server](/guides/remote-mcp/#over-http-ssoxy-mcp-port), you can also run ssoxy with
`mcp --port` and add it to mcpproxy as an HTTP server. mcpproxy then handles the sign-in itself: a
signed-out start shows "Sign-in required" instead of failing and retrying.

1. Add the server to `mcp_config.json` with both its `url` and the `command` that serves it, so
   mcpproxy starts `ssoxy mcp --port`, waits for the port, connects, and stops it with the server:

   ```json
   {
     "mcpServers": [
       {
         "name": "app",
         "protocol": "http",
         "url": "http://127.0.0.1:8931/mcp",
         "command": "ssoxy",
         "args": ["mcp", "https://app.example.org/mcp", "--port", "8931"],
         "isolation": { "mode": "none" },
         "enabled": true
       }
     ]
   }
   ```

   The port in `url` and in `--port` must match. [Finding the command](#finding-the-command) and
   [Environment](#environment) apply as for a stdio server, and `isolation` keeps ssoxy out of
   Docker, where it can't read your browser.

   <!-- TODO: drop this note once https://github.com/smart-mcp-proxy/mcpproxy-go/pull/2136 is merged and released, and name that version. -->
   No mcpproxy release starts a `command` for an HTTP `url` yet
   ([smart-mcp-proxy/mcpproxy-go#2136](https://github.com/smart-mcp-proxy/mcpproxy-go/pull/2136)).
   Until then, leave `command`, `args` and `isolation` out, and start ssoxy yourself, in a
   terminal or as a program that starts when you sign in:

   ```sh
   ssoxy mcp https://app.example.org/mcp --port 8931
   ```

2. While you're signed out, mcpproxy shows the server as "Sign-in required". Sign in from the tray,
   the Web UI or `mcpproxy auth login --server=app`. The page that opens takes you through logging
   in to the site and then asks you to let mcpproxy in.

When the session ends at the site, the next call fails with an authentication error and the server
shows "Sign-in required" again. `ssoxy mcp --port` keeps the tokens it gave mcpproxy, so restarting it or
mcpproxy, or editing the server's entry, doesn't sign you out. This setup was tested against a test server, not a
real site.

## Troubleshooting

`mcpproxy upstream list` shows each server's state. `mcpproxy upstream logs grafana` shows the
server's log, with every line ssoxy writes to stderr; they start with `ssoxy:`. The log is the file
`server-<name>.log` in mcpproxy's log folder: `~/Library/Logs/mcpproxy/` on macOS,
`%LOCALAPPDATA%\mcpproxy\logs\` on Windows, `~/.local/state/mcpproxy/logs/` on Linux
([Logging](https://docs.mcpproxy.app/logging/)). The error mcpproxy shows can leave out the line
that explains it, such as `command not found`, so read the log too.

| The log or error says | Fix |
| --- | --- |
| `ssoxy: command not found` or `command not found: ssoxy`, or on Windows `'ssoxy' is not recognized` | [Finding the command](#finding-the-command) |
| `ssoxy: could not find mcp-grafana` (or another tool) | [Install the tools ssoxy runs](/guides/install-tools/#when-ssoxy-cant-find-it) |
| `mise-shim: failed to execute mise: program not found` (Windows) | Put `mise.exe`'s folder on `Path` too: [Install the tools ssoxy runs](/guides/install-tools/#windows) |
| `exec ssoxy failed: No such file or directory` | Add `"isolation": { "mode": "none" }`. |
| `mise ERROR No version is set for shim`, or `is not provided by the active` | Install with `mise use -g`, and pass your `MISE_*` variables in `env`. |
| `Failed to resolve secret reference` (in mcpproxy's own log, `main.log`) | A variable named in the server's `env` isn't set where mcpproxy runs. Remove it from `env`. |
| `site_not_allowed` | Allow the site once: `ssoxy allow add <host>` ([why](/guides/connect-a-tool/)). |
| `could not reach the ssoxy browser extension` | Start the browser that has the extension, then retry. |
| `the ssoxy extension is connected in Chrome and Brave` | Add `--browser chrome` (or `brave`) to `args`, or set `"browser"` in the ssoxy config file. |
| `ssoxy: the session for … expired; log in at …` | Log in at that address in the browser ssoxy reads, then wait about 30 seconds with the cookies method. |
| `ssoxy: port 8931 on 127.0.0.1 is in use` | Another program, maybe another `ssoxy mcp --port`, has that port. Stop it, or pick another port in both `url` and `--port`. |

Restart a server from the tray or the Web UI, or with `mcpproxy upstream restart grafana`. mcpproxy
gives a server 30 seconds to start, which `init_timeout` in the server's entry can raise, and a tool
call 2 minutes, which only the top-level `call_tool_timeout` sets. A call of `ssoxy mcp` that
waits for you answers after 45 seconds, so that limit doesn't cut it. `run_action` is the
exception: it still waits five minutes.
A page still loading 100 seconds into a call is [`timed_out`](/web/errors/), for the same reason.
