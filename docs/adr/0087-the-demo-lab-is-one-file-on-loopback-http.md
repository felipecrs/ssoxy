# ADR 0087: The demo lab is one file, on plain HTTP at `localhost`

Status: accepted (2026-12-19). Sits beside the SSO lab, `e2e/sso`
([the SSO lab](../e2e-tests.md#the-sso-lab)), which it leaves as it is. The walkthrough uses the
extension method, the default ([ADR 0027](0027-extension-by-default.md)), and the recording the cookies method.

## Context

The first run of the docs sends a new user to Wikipedia, and the case ssoxy exists for, an MCP server
reaching an app behind single sign-on with the browser's session, needs a company's login. `e2e/sso`
has that case with no company, but a person cannot use it: nothing is published on the host, its
`*.lab.test` names resolve only inside its network, and its TLS comes from a CA that only its client
container trusts. A real browser cannot sign in to it.

The demo needs the lab's idea in a form that a person's own browser can sign in to, with the commands
copy-paste on Windows, macOS and Linux, and no change to the machine beyond what the walkthrough says.

## Decision

`demo/compose.yaml` is Grafana with its own single sign-on login (generic OAuth against Dex, one
static user), with the two ports published on `127.0.0.1` over plain HTTP, and nothing else.

- **One file.** The three provisioning files and Dex's config are `configs:` with inline `content`,
  so Compose can read the whole lab from the repository (`docker compose -f
  https://github.com/felipecrs/ssoxy.git#master:demo/compose.yaml up -d --wait`, the form Docker
  documents under "Using a git repository" in `docker compose`'s reference) and a person clones
  nothing. `e2e/sso` stays as it is: CI depends on it, and its TLS, identity-aware proxy, Argo CD and
  Vault are what a first try does not need.
- **Plain HTTP.** The browser trusts no CA and edits no hosts file. Grafana's cookie has no `Secure`
  flag, so it works over HTTP.
- **The site is `http://localhost:3000`.** Dex is at `http://127.0.0.1:5556`, a different cookie host,
  so `localhost` holds Grafana's cookies and none of Dex's.
- **Dex is the only way in.** `GF_AUTH_DISABLE_LOGIN_FORM` only hides the form: on 2026-12-19
  `curl -u admin:admin http://localhost:3000/api/user` answered 200 as the Grafana admin, on a port
  that is now published on the host. So the lab also sets `GF_AUTH_BASIC_ENABLED=false` and
  `GF_SECURITY_DISABLE_INITIAL_ADMIN_CREATION=true`, and Dex's user is a `Viewer`, which is all the
  read tools of the walkthrough need.
- **Grafana keeps its default rotation of 10 minutes** (`token_rotation_interval_minutes`). Only the
  recording sets the minimum, 2, in `compose.tape.yaml`, so that ssoxy renews the session within the
  video. The walkthrough's path, the extension method with a Grafana tab open, was not measured with a
  rotation (see below), so the lab doesn't make it happen more often than Grafana does.
- The walkthrough's agent half is `mcp-grafana` through `ssoxy run`, the recipe of
  `site/src/content/docs/recipes/mcp-servers/grafana.md` with no service account.

`demo/tape` records the terminal half of a demo video headless: a container with a signed-in
Chromium, ssoxy, `mcp-grafana`, a stand-in for the agent (`agent.mjs`: no model, so every recording
is the same) and [vhs](https://github.com/charmbracelet/vhs). It reads the browser's cookie store (the
`cookies` method), since the extension method needs a desktop browser.

## Evidence

Measured on 2026-12-19 with ssoxy 0.16.0, Grafana 13.4.0, Dex 2.46.1, `mcp-grafana` 2.7.0 and Chromium
from Debian trixie, in Linux containers on Docker 29.10.2 and Compose 5.8.1 (WSL2).

| Question | Result |
|---|---|
| `mcp-grafana` with no token, at `http://localhost:3000` | `[GET /search][401] searchUnauthorized {"message":"Unauthorized"}` |
| The cookies method, Chromium signed in through Dex | ssoxy sends `grafana_session` and `grafana_session_expiry` from `/root/.config/chromium/Default`; `search_dashboards` and `get_dashboard_summary` return the Orders dashboard |
| The extension method, the extension loaded unpacked in a running headless Chromium with `http://localhost/*` granted | `ssoxy cookies http://localhost:3000 --method extension` lists the same two names; `ssoxy run … -- curl /api/user` answers 200 as `lab@lab.test` |
| A second call 130 s after the first, one `mcp-grafana` kept running, with the rotation interval at 2 minutes as the recording sets it | `ssoxy: rotated Grafana's session token for http://localhost:3000, retrying`, then the data |
| `http://grafana.localhost:3000`, Chromium signed in | The browser resolves it and signs in. ssoxy reads the cookies, then fails: `dns error: failed to lookup address information: Name or service not known`. glibc without systemd's `nss-myhostname` (Debian's `hosts: files dns`) does not resolve `*.localhost`, and ssoxy resolves the site itself. `getent hosts grafana.localhost` fails the same way; curl resolves it on its own |
| `[System.Net.Dns]::GetHostAddresses("grafana.localhost")` on Windows 11 | `::1` and `127.0.0.1` |
| `curl.exe` on Windows to `http://localhost:3000` with Docker in WSL | Reaches Grafana: 401 for `/api/user`, 200 for `/api/health` |
| `docker compose -f https://github.com/felipecrs/ssoxy.git#try-it-demo:demo/compose.yaml up -d --wait`, then `docker compose -p ssoxy-demo down` | Up in 32 s; down leaves no container |
| Time to the first answer, `up -d --wait` then a headless sign-in and one `search_dashboards` through ssoxy | Cold, with both images pulled: 37.1 s, then 4.0 s (41.2 s). Warm, three runs: 17.4 to 20.1 s, then 3.7 to 4.9 s. The call itself: 0.26 to 0.42 s. With Grafana capped at half a CPU, `up --wait` took 30 to 77 s |
| Disk | Grafana 2.02 GB, Dex 218 MB, as `docker image ls` reports them |

So `*.localhost` works in every browser and on Windows but not on every Linux, and `localhost` works
everywhere a browser and ssoxy do. The price of `localhost` is that a cookie has no port: `ssoxy allow
add localhost` lets ssoxy use the session of every app on the machine's `localhost`, on any port, not
only Grafana's. The walkthrough says so and ends with `ssoxy allow remove localhost`. A host name of
its own would limit that, and ssoxy could resolve `*.localhost` itself as curl and the browsers do
(RFC 6761 §6.3 says an application may); neither is in this change.

## Not measured

The extension's Allow button for `localhost` (a browser prompt that a headless run cannot answer: the
run stands in for it with the manifest's host permission, as `crates/ssoxy/tests/chrome.rs` does);
the rotation with the extension method and a Grafana tab open (the measurement above is the cookies
method with the browser closed; with a tab open, [the Grafana recipe](../../site/src/content/docs/recipes/mcp-servers/grafana.md)
says the page and ssoxy take turns);
ssoxy on macOS and on Windows against the lab (Docker publishes the ports there, but signing in
with a desktop browser can't be automated without taking over the desktop); Firefox.
