# Run ssoxy under MCPProxy

[MCPProxy](https://mcpproxy.app) keeps your MCP servers running in the background and gives your
agents one endpoint for all of them. ssoxy runs there as a stdio server, but mcpproxy does three
things that get in its way unless you set the server up for them: it may run servers in Docker, it
passes them only part of your environment, and it looks commands up its own way.

Tested with mcpproxy 0.76.0 and `ssoxy-cookies` 0.4.1: on Linux in the
[SSO lab](e2e-tests.md#the-sso-lab), with Grafana behind an identity-aware proxy, and on Windows
with a stand-in browser.

## Set it up

1. Install ssoxy with mise, as in [Install](../README.md#install). Use `-g`: mcpproxy doesn't
   start servers in your project folders, so a project's `mise.toml` doesn't apply.

   ```sh
   mise use -g packslip:github.com/felipecrs/ssoxy/ssoxy-cookies
   ```

2. Check that mcpproxy can find `ssoxy-cookies`, as described in
   [Finding the command](#finding-the-command).

3. Add the server to `mcp_config.json`: `~/.mcpproxy/mcp_config.json`, or
   `%USERPROFILE%\.mcpproxy\mcp_config.json` on Windows. mcpproxy picks up the change without a
   restart. This entry wraps Grafana's MCP server, as in the [Grafana recipe](mcp-servers/grafana.md):

   ```json
   {
     "mcpServers": [
       {
         "name": "grafana",
         "protocol": "stdio",
         "command": "ssoxy-cookies",
         "args": [
           "run", "https://grafana.example.org", "--browser", "chrome",
           "--token-env", "GRAFANA_SERVICE_ACCOUNT_TOKEN",
           "--env", "GRAFANA_URL=https://grafana.example.org", "--",
           "mise", "x", "github:grafana/mcp-grafana", "--", "mcp-grafana"
         ],
         "isolation": { "mode": "none" },
         "enabled": true
       }
     ]
   }
   ```

   For a [remote MCP server](../README.md#remote-mcp-servers), the arguments are
   `["mcp", "https://app.example.org/mcp", "--browser", "chrome"]`.

4. Approve the server. mcpproxy quarantines a server it first finds in the config file until you
   approve it in the Web UI or with `mcpproxy review approve grafana --yes`
   ([Security quarantine](https://docs.mcpproxy.app/features/security-quarantine/)). For a server
   you wrote yourself, `"quarantined": false` in its entry skips this step. A quarantined server
   still starts for a second while mcpproxy lists its tools for review, so ssoxy reads your session
   then, and opens the login page if it finds none.

`"isolation": { "mode": "none" }` keeps the server out of Docker. When Docker is running, a fresh
mcpproxy install turns on Docker isolation for every stdio server
([Security isolation](https://docs.mcpproxy.app/features/docker-isolation/)). ssoxy needs your
browser's cookie store and has to open the login page in your browser, and a container has neither.
The container image doesn't have ssoxy either, so the server never starts, and its log shows
`exec ssoxy-cookies failed: No such file or directory`.

## Finding the command

On Windows, mcpproxy starts servers with `cmd /c` and adds your user and system `Path` from the
registry to its own `PATH`. mise's Windows setup puts its shims folder, `%LOCALAPPDATA%\mise\shims`,
on your user `Path` ([mise: Shims](https://mise.jdx.dev/dev-tools/shims.html)), so `ssoxy-cookies`
is found. In the Windows test, mcpproxy's own `PATH` was only `C:\Windows\System32;C:\Windows`, and
it still found the shim. If yours doesn't, quit the tray and start it again, so that it picks up
your current `Path`.

On macOS and Linux, mcpproxy runs the command through your login shell, `$SHELL -l -c`. A login shell
reads `~/.zprofile` (zsh) or `~/.bash_profile` or `~/.profile` (bash), but not `~/.zshrc` or
`~/.bashrc`, so `mise activate` in `~/.zshrc` doesn't reach mcpproxy. mise's docs recommend shims in
the login profile for programs that don't start from your terminal:

```sh
echo 'eval "$(mise activate zsh --shims)"' >> ~/.zprofile
```

For bash, write `bash` and use `~/.bash_profile`, or `~/.profile` if that's the file you have. Then
check what a login shell finds, starting from an environment as empty as a service's:

```sh
env -i HOME="$HOME" "$SHELL" -l -c 'command -v ssoxy-cookies mise'
```

It should print both paths: the example also runs mise, to start mcp-grafana. If `ssoxy-cookies` is
missing, the server fails at start with `zsh:1: command not found: ssoxy-cookies` in its log.

## Environment

mcpproxy gives a server only a short list of your environment variables: `PATH`, `HOME`, the temp
and locale variables, and a few more for each OS
([Configuration](https://docs.mcpproxy.app/configuration/), "Environment"). Pass anything else in
the server's `env`. `${env:NAME}` copies a variable from mcpproxy's own environment and stops the
server from starting when that variable isn't set, so list only the ones you have:

```json
"env": {
  "DISPLAY": "${env:DISPLAY}",
  "WAYLAND_DISPLAY": "${env:WAYLAND_DISPLAY}"
}
```

These are the variables ssoxy needs:

| Variable | What happens without it |
| --- | --- |
| `DISPLAY`, `WAYLAND_DISPLAY` (Linux) | The browser ssoxy starts for the login page has no screen to open on. In the test, it got neither, though mcpproxy had both. |
| `DBUS_SESSION_BUS_ADDRESS` (Linux) | Notifications use `$XDG_RUNTIME_DIR/bus`, the usual address on systemd desktops. Pass it if yours is elsewhere. |
| `MISE_DATA_DIR` and other `MISE_*` | mise looks in its default folders. In the Windows test, it ran an older ssoxy left in `%LOCALAPPDATA%\mise` instead of the one in `MISE_DATA_DIR`. |
| `ProgramFiles(x86)` (Windows) | ssoxy doesn't find Edge, which installs there, and opens the login page in your default browser. |
| `SSOXY_NOTIFY` | Ignored. Put `--notify` in `args` instead. |
| `HTTPS_PROXY` and the other proxy variables | mcpproxy forwards them only with `"forward_proxy_env": true` in its config. |

## Logging in and expiry

What you see depends on how ssoxy runs the server. Times are from the lab, with headless Chromium.

| | `run` (ssoxy in front of a local server) | `mcp` (ssoxy in front of a remote server) |
| --- | --- | --- |
| Start, logged in | Ready about 1 second after mcpproxy starts. | Ready in under a second, with its tools listed by 3 seconds. |
| Start, logged out | Ready, with all its tools. ssoxy opens the login page and notifies you. Calls answer that you must log in. | Fails to start, showing ssoxy's "log in" message as the error. mcpproxy retries every 30 seconds, and ssoxy opens the login page and notifies you once a minute. |
| Session expires while running | Stays ready. Calls answer, within 0.05 seconds, that the session expired and where to log in. | Stays ready. Calls fail with the same message. |
| After you log in | The next call works, with no restart. | Once started, the next call works. If it started logged out, it connects at mcpproxy's next retry. |

Chrome writes a new cookie to disk about 30 seconds after you log in, and ssoxy reads it from disk,
so calls keep answering "log in" for those 30 seconds (see
[the Grafana recipe](mcp-servers/grafana.md#the-first-30-seconds-after-you-log-in)). In the lab,
the `mcp` server that started logged out connected 38 seconds after the login.

- mcpproxy retries a failed server less often after 20 failures, every 30 minutes by its docs. An
  `mcp` server that waited a long time for your login can sit there after you log in; restart it.
- mcpproxy pings each server every 30 seconds, and the `mcp` server passes the ping on to the
  remote server. While you're logged out, that ping makes ssoxy reopen the login page and notify you
  about once a minute, even if no agent is using the server.
- On Windows, mcpproxy ends a server's whole process tree when it stops or restarts the server. A
  browser that ssoxy started for the login page, because it wasn't running yet, closes with it. For
  an `mcp` server that started logged out, that happens within seconds, when ssoxy exits. Start your
  browser yourself before you log in. A browser that was already running just gets a new tab and
  stays open. On Linux, the browser outlived both a restart and mcpproxy itself.
- Several ssoxy servers run side by side without trouble. In the lab, three were ready within
  1.2 seconds of mcpproxy starting, and when several find the session missing at once, you get one
  login page and one notification.

## Troubleshooting

`mcpproxy upstream list` shows each server's state. `mcpproxy upstream logs grafana` shows the
server's log, with every line ssoxy writes to stderr; they start with `ssoxy:`. The log is the file
`server-<name>.log` in mcpproxy's log folder: `~/Library/Logs/mcpproxy/` on macOS,
`%LOCALAPPDATA%\mcpproxy\logs\` on Windows, `~/.local/state/mcpproxy/logs/` on Linux
([Logging](https://docs.mcpproxy.app/logging/)). Read the log, not only the error mcpproxy shows.
When the shell couldn't find `ssoxy-cookies`, the error said the server "produced no stderr output"
while the log had the `command not found` line.

| The log or error says | Fix |
| --- | --- |
| `command not found: ssoxy-cookies`, or `'ssoxy-cookies' is not recognized` | [Finding the command](#finding-the-command) |
| `exec ssoxy-cookies failed: No such file or directory` | Add `"isolation": { "mode": "none" }`. |
| `mise ERROR No version is set for shim`, or `is not provided by the active` | Install with `mise use -g`, and pass your `MISE_*` variables in `env`. |
| `ssoxy: the session for … expired; log in at …` | Log in at that address in the browser you named, then wait about 30 seconds. |

Restart a server from the tray or the Web UI, or with `mcpproxy upstream restart grafana`. mcpproxy
gives a server 30 seconds to start (`init_timeout`) and a tool call 2 minutes
(`call_tool_timeout`); set either in the server's entry if your server needs longer.
