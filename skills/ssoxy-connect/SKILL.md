---
name: ssoxy-connect
description: "Put ssoxy in front of an MCP server or a CLI whose site sits behind the user's browser sign-in (SSO, an identity-aware proxy, oauth2-proxy). Pick run, run --mcp, mcp or a shim, map the {url}, {token}, {proxy} and {ca} placeholders, allow the site, write the MCP host config and check that it works."
---

# Put ssoxy in front of a tool

ssoxy gives a command or an MCP server the session the user is already signed in to in their
browser, through a loopback proxy on `127.0.0.1`. Use this skill when the user wants a tool such as
`mcp-grafana`, `teamcity` or `vault` to reach a site that only a browser session gets through.

Never ask the user for a password, a cookie or a token for the site, and never put a cookie value in
a file, a log or a command line. ssoxy attaches the session itself.

## 1. Check the install

```sh
ssoxy setup --json
```

`ok: false` says in `data.missing` what to do (register a browser, install the extension, allow a
site). Do what it says, or ask the user to, before going on. Changing a browser (`--browser`, `--render`)
is the user's call: ask first.

## 2. Pick the form

| The tool is | Use | Who starts it |
|-------------|-----|---------------|
| A local stdio MCP server that calls the site | `ssoxy run https://app.example.org --mcp --env 'APP_URL={url}' --env 'APP_TOKEN={token}' -- server` | The MCP host |
| A remote MCP server, reached by URL, behind the login | `ssoxy mcp https://app.example.org/mcp` | The MCP host |
| A CLI the user types (`teamcity`, `vault`) | `ssoxy shim add app https://app.example.org --env 'APP_URL={url}' --env 'APP_TOKEN={token}'`, then the CLI by its own name | The user |
| A script or a one-off command | `ssoxy run https://app.example.org --env 'APP_URL={url}' --env 'APP_TOKEN={token}' -- command` | You |

Check the recipes first: one for the same tool holds the flags that were tested. Copy its config and
change the site.

- CLIs: [grafanactl](references/cli/grafanactl.md), [teamcity](references/cli/teamcity.md),
  [vault](references/cli/vault.md).
- MCP servers: [alertmanager](references/mcp-servers/alertmanager.md),
  [argocd](references/mcp-servers/argocd.md), [grafana](references/mcp-servers/grafana.md),
  [jenkins](references/mcp-servers/jenkins.md), [notion](references/mcp-servers/notion.md),
  [prometheus](references/mcp-servers/prometheus.md),
  [sonarqube](references/mcp-servers/sonarqube.md),
  [teamcity](references/mcp-servers/teamcity.md), [vault](references/mcp-servers/vault.md).
- REST APIs: [gmail-calendar-tasks](references/apis/gmail-calendar-tasks.md): Gmail, Calendar and Tasks, with
  Google's own routes first and `--sapisid-origin` for Calendar on a browser session;
  [google-home](references/apis/google-home.md): Google Home's devices as unofficial, read-only MCP
  tools of `ssoxy mcp` (an API tool), for when Google's Home MCP server is not an option;
  [youtrack](references/apis/youtrack.md): a browser session gave a guest in the one
  report so far, and the page says what to use.

For a tool with no recipe, read what environment variables or flags it takes for its
base URL and its token, and map them as below. The
[tested tools catalog](https://ssoxy.felipecrs.com/tools/) lists more, and the ones known not to work.

The tool's own name goes after `--`, installed by the user, found on the `PATH` the host gives
ssoxy: [install-tools](references/install-tools.md). Never write `mise x`, `npx` or `uvx` in the command.

## 3. Map the placeholders

ssoxy replaces these in `--env` values (and `{url}` and `{ca}` in the command's arguments too):

| Placeholder | Becomes | Give it to the tool as |
|-------------|---------|------------------------|
| `{url}` | `http://127.0.0.1:<port>`, no trailing slash | The tool's base URL: `--env 'APP_URL={url}'`. A site at `https://example.org/grafana` is `'{url}/grafana'`. |
| `{token}` | A random per-run secret | The token the tool sends in `Authorization` (`Bearer`, another scheme, or the Basic password): `--env 'APP_TOKEN={token}'`. Never in arguments: ssoxy refuses it there. |
| `{proxy}` | `http://ssoxy:<token>@127.0.0.1:<port>` | For a tool that can't set a header: `HTTP_PROXY={proxy}`, with `http://ssoxy.invalid` as the site's URL (not `{url}`), or `HTTPS_PROXY={proxy}` with the site's own `https://` URL and `{ca}` trusted. Clear `NO_PROXY` and `no_proxy`: `--env NO_PROXY= --env no_proxy=`. |
| `{ca}` | The path of the run's CA certificate | `SSL_CERT_FILE` or `NODE_EXTRA_CA_CERTS`: required for a tool that goes through `HTTPS_PROXY={proxy}`. |

- The tool must send `{token}` on every request. When it sends its own `Authorization` (an API
  token for the app behind the proxy), put ssoxy's token in `Proxy-Authorization` instead, or use
  `{proxy}`. The recipes show both.
- A tool that calls a public endpoint without the token needs `--allow-anonymous`.
- Quote `{...}` in PowerShell and fish. In a host's JSON, each argument is a string: no quotes.

## 4. Allow the site

ssoxy reads the session only for a host in the user's `allow` list. With ssoxy's own MCP server
connected, call its `request_access` tool, with every site you need: it asks the user once and
writes the list, and `status` says what else is missing. Otherwise tell the user which host you will add, and why: it lets that site
use their browser session through ssoxy. After their yes:

```sh
ssoxy allow add app.example.org
```

Without it, every command stops with `site_not_allowed` before it reads a cookie, and its `user`
hint says this command. The extension also has its own per-site permission, which only the user can
grant, in the extension's popup.

## 5. Write the config

For a remote MCP server, or a site already in the user's ssoxy config file, print the host's entry
and paste it into the file it names:

```sh
ssoxy mcp config https://app.example.org/mcp --host claude-code
```

`--host` is `claude-code`, `vscode`, `cursor`, `claude-desktop` or `hermes`. Add `--name` for another entry
name, and `--absolute` for a host that starts programs without the user's `PATH` (a macOS desktop
app). For a local MCP server, copy the recipe's JSON entry. For a CLI, run the recipe's
`ssoxy shim add` line, then add the shim directory it prints to the `PATH`, ahead of the real tool.

`ssoxy mcp config` has no format for MCPProxy. If the user runs MCPProxy, add the server to its
`mcp_config.json` instead, as [mcpproxy](references/mcpproxy.md) shows: `"protocol": "stdio"`,
`"command": "ssoxy"`, the same `args`, and `"isolation": {"mode": "none"}`. MCPProxy quarantines a
new server until the user approves it: leave that to the user. Don't run `mcpproxy review approve`
or set `"quarantined": false` yourself, and tell the user the entry turns Docker isolation off.

## 6. Check that it works

- CLI: run one read-only command of the tool, such as `teamcity run list`.
- MCP server: ask the host to list the server's tools, then call one that only reads.
- Add `--json` to an `ssoxy` command to read its result; exit `0` is success, `1` means the user
  must act or the answer is partial, `2` is a wrong argument, `70` is a failure of ssoxy.

When a command fails, branch on the `code` of its error:

| Code | What to do |
|------|------------|
| `site_not_allowed` | Step 4, or the extension's permission for the site. |
| `needs_user` | The site wants a sign-in, a captcha or a consent: ask the user to do it in their browser, then run again. Never look for another way around it. |
| `extension_not_connected` | Step 1: the extension is not connected in the browser. |

A check can open a window. With no session for the site, `ssoxy run` and `ssoxy mcp` open the site's
login page in the user's browser, and may show a dialog or a notification. Run them when the user
is at the machine. `--ask never --notify never`, which `run` and `mcp` accept (`setup`, `allow` and
`mcp config` take neither), turns off ssoxy's dialogs and notifications, but not
that login page. Stop at `needs_user` and tell the user.

Tell the user what you changed (the `allow` list, a host config file, the shims) and which tool you
ran to check it.
