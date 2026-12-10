# Argo CD

<!-- Copied from site/src/content/docs/recipes/mcp-servers/argocd.md: edit that page, then run `SSOXY_WRITE_SKILLS=1 cargo test -p ssoxy-webtools skills`. -->

The [Argo CD MCP server](https://github.com/argoproj-labs/mcp-for-argocd) (`argocd-mcp`) needs an
Argo CD API token. Users who log in through SSO often can't get one: `/api/v1/session` accepts local
accounts only, and API tokens belong to accounts an admin sets up
([Argo CD API docs](https://argo-cd.readthedocs.io/en/stable/developer-guide/api-docs/)). ssoxy gives
`argocd-mcp` the session you already have in the Argo CD web UI instead.

## Install

Install it once, globally, and add `@0.9.0` to pin the version tested. The [project](https://github.com/argoproj-labs/mcp-for-argocd) has
its own install instructions, and [Install the tools ssoxy runs](../install-tools.md) covers the `PATH` your MCP host needs:

```sh
mise use -g node npm:argocd-mcp
```

A Node.js server needs Node.js to run, which `node` in the command installs.

## MCP host configuration

Allow the site once, so ssoxy may use your session there: `ssoxy allow add argocd.example.com` ([why](https://ssoxy.felipecrs.com/guides/connect-a-tool/)). Then add the server to your MCP host:

```json
{
  "mcpServers": {
    "argocd": {
      "command": "ssoxy",
      "args": [
        "run", "https://argocd.example.com", "--mcp",
        "--env", "ARGOCD_API_TOKEN={token}", "--env", "ARGOCD_BASE_URL={url}", "--", "argocd-mcp", "stdio"
      ]
    }
  }
}
```

`argocd-mcp` sends `ARGOCD_API_TOKEN` as a bearer token, so ssoxy's random token goes there, and
ssoxy puts its local URL in `ARGOCD_BASE_URL`. Add `"env": {"MCP_READ_ONLY": "true"}` to hide the
tools that change things (sync, create, update, delete, resource actions).

The configs here use the extension method, the default, which hasn't been tried against Argo CD.
The [SSO lab](https://github.com/felipecrs/ssoxy/blob/master/docs/e2e-tests.md#argo-cd) verified them with the cookies method: add
`"--method", "cookies", "--browser", "<name>"` to run them that way.

## With an API token of your own

Behind an identity-aware proxy, you may have an Argo CD API token as well: your browser's session
gets you past the proxy, and Argo CD wants the token. `argocd-mcp` can't add a header for ssoxy's
token, so it takes ssoxy as its HTTP proxy instead, and its own token stays in the host's `env`:

```json
{
  "mcpServers": {
    "argocd": {
      "command": "ssoxy",
      "args": [
        "run", "https://argocd.example.com", "--mcp",
        "--env", "HTTP_PROXY={proxy}", "--env", "NO_PROXY=", "--env", "no_proxy=",
        "--env", "NODE_USE_ENV_PROXY=1",
        "--env", "ARGOCD_BASE_URL=http://ssoxy.invalid", "--", "argocd-mcp", "stdio"
      ],
      "env": { "ARGOCD_API_TOKEN": "<your Argo CD API token>" }
    }
  }
}
```

`{proxy}` becomes ssoxy's address with its token as the password. Node.js's `fetch` sends requests
through `HTTP_PROXY` only with `NODE_USE_ENV_PROXY=1`, from v22.21.0 and v24.0.0 on, and prefers
`http_proxy` when both are set; ssoxy sets `http_proxy` to the same value, so one from your shell
can't get `argocd-mcp`'s token. `ARGOCD_BASE_URL` is `http://ssoxy.invalid`, a name that doesn't
resolve: ssoxy sends the request on to Argo CD over HTTPS, with your session for the proxy and
`argocd-mcp`'s token for Argo CD, and an `argocd-mcp` that skipped the proxy, such as one on an
older Node.js, fails at the DNS lookup. See [ADR 0013](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0013-proxy-authorization.md).

This was tested with oauth2-proxy standing in for the identity-aware proxy, not with Google IAP.
Google's documentation says that IAP, when it finds no valid credential in `Proxy-Authorization`,
["continues to process the Authorization header"](https://docs.cloud.google.com/iap/docs/authentication-howto#authenticate-proxy-header),
and ssoxy sends it none, so IAP may read `argocd-mcp`'s token as its own. When the proxy's session
expires, `argocd-mcp` gets the proxy's 401 and ssoxy says where to log in, without opening the
login page: with the command's own token on the request, the 401 may be Argo CD's.

## What was tested

The scenarios below passed with Argo CD v3.6.4 and `argocd-mcp` 0.9.0, in the
[SSO lab](https://github.com/felipecrs/ssoxy/blob/master/docs/e2e-tests.md#argo-cd) with Chromium on Linux. The lab's
[`compose.argocd.yaml`](https://github.com/felipecrs/ssoxy/blob/master/e2e/sso/compose.argocd.yaml) and its client's
[`package.json`](https://github.com/felipecrs/ssoxy/blob/master/e2e/sso/client/package.json) pin the versions it runs now. Each scenario
logs in through the Argo CD web UI and starts `argocd-mcp` through ssoxy's cookies method. The first five
list and read an application, and sync it until Argo CD reports the sync as succeeded:

| Scenario | Login | Result |
|---|---|---|
| `argocd` | local `admin` account, Argo CD's login form; then log out in the browser while `argocd-mcp` runs | works; after the logout, ssoxy reports the expired session and keeps running, and tools work again about 30 s after the next login |
| `argocd-sso` | SSO, OIDC against Dex | works |
| `argocd-iap` | Argo CD behind an identity-aware proxy (oauth2-proxy standing in for Google IAP), then Argo CD's own login | works: ssoxy sends both sessions' cookies |
| `argocd-iap-own-token` | the identity-aware proxy only; `argocd-mcp` brings the local `admin`'s API token through `{proxy}`, as [above](#with-an-api-token-of-your-own) | works: Argo CD records the sync as `admin`'s, and an `http_proxy` inherited from the shell gets nothing. With `HTTP_PROXY` alone, that `http_proxy` gets `argocd-mcp`'s token; without `NODE_USE_ENV_PROXY`, `argocd-mcp` fails at the DNS lookup of `ssoxy.invalid`. curl, sending ssoxy's token in `Proxy-Authorization` and the admin's in `Authorization`, reads `admin`'s user info; without ssoxy's token, ssoxy refuses it |
| `argocd-split-token` | SSO user whose token is over 4 KB | works: Argo CD splits it into `argocd.token` and `argocd.token-1`, and ssoxy sends both |
| `argocd-session-cookies` | restart the browser, with and without session restore | see [The session cookie](#the-session-cookie) |
| `argocd-renewal` | local `admin` with 6-minute sessions, browser closed after login | works for the 8 minutes tested: Argo CD renews the token and ssoxy keeps the new one |
| `argocd-logout-after-renewal` | local `admin` with 6-minute sessions; ssoxy gets a renewed token, then the browser logs out | `argocd-mcp` keeps working: see [Logging out](#logging-out) |

Writes work with cookie authentication. Argo CD's protection against cross-site requests is to
accept non-GET requests only with `Content-Type: application/json`
([GHSA-92mw-q256-5vwg](https://github.com/argoproj/argo-cd/security/advisories/GHSA-92mw-q256-5vwg)),
which `argocd-mcp` always sends. It calls Argo CD's REST API (the `argocd` CLI's gRPC-web isn't
involved), so ssoxy proxies it like any HTTP API.

## The session cookie

Argo CD keeps the session in the `argocd.token` cookie, without an expiry date, so the browser
treats it as a session cookie. In the lab, Chromium handled it like this:

| | Default startup | "Continue where you left off" |
|---|---|---|
| While the browser runs | written to disk about 30 s after login | same |
| After quitting the browser | still on disk | still on disk |
| After starting the browser again | deleted, and the web UI asks you to log in | kept, and you are still logged in |

For ssoxy, that means:

- With `--method cookies`, wait about 30 seconds after logging in before you start the MCP server,
  or ssoxy won't find the session on disk yet.
- Turn on "Continue where you left off" (`chrome://settings/onStartup`). Without it, every browser
  restart logs you out of Argo CD. A running ssoxy keeps its copy of the session in memory, but once
  that session ends, logging in again is the only way back.
- On Windows, the cookies method reads the cookie store only while the browser is closed, and Chrome
  and Edge not at all (see
  [Supported browsers](https://ssoxy.felipecrs.com/reference/browsers/)). Log in, wait 30 seconds, quit the
  browser, then start the MCP server. You can open the browser again afterwards: ssoxy already has
  the session. After each new login, quit the browser once more so ssoxy can read it.
  The extension method, which the configs above use, reads the running browser instead.

## When the session ends

A local account's session lasts `users.session.duration` (24 hours by default, in `argocd-cm`; see
[argocd-cm.yaml](https://argo-cd.readthedocs.io/en/stable/operator-manual/argocd-cm-yaml/)). An SSO
session lasts as long as the identity provider's ID token, unless Argo CD can refresh it: when the
provider issues refresh tokens, Argo CD refreshes the ID token once it expires, or before that with
`refreshTokenThreshold` in `oidc.config`
([`getClaims`](https://github.com/argoproj/argo-cd/blob/v3.6.3/server/server.go#L1629)).

In the last 5 minutes of a local account's session, Argo CD answers any API call with a new token in
a `Set-Cookie` header, with a new ID (`jti`) and the session's full duration again
([`Parse`](https://github.com/argoproj/argo-cd/blob/v3.6.3/util/session/sessionmanager.go#L335-L340)).
ssoxy keeps that cookie in memory, so a local session doesn't run out while `argocd-mcp` makes a
call at least every 5 minutes, even with the browser closed. A refreshed SSO token comes back the
same way, in a `Set-Cookie`, so ssoxy should keep it too; that's untested, because the lab's Dex
gives Argo CD no refresh tokens.

When the session ends, ssoxy prints that it expired, opens the Argo CD login page in your browser,
and answers 401 with a JSON error. Every `argocd-mcp` tool but `get_application_workload_logs`
returns a JSON answer as its result, whatever the status, so the model reads ssoxy's message, such
as `{"error":"session_expired","message":"ssoxy: the session for https://argocd.example.com
expired; log in at …"}`. Log in again and retry; the MCP server doesn't need a restart.

### Logging out

Logging out in the web UI revokes only the token the browser sends
([logout handler](https://github.com/argoproj/argo-cd/blob/v3.6.3/server/logout/logout.go#L112-L131)).
Until Argo CD renews it, ssoxy holds that same token, so the logout cuts `argocd-mcp` off too. Once
ssoxy has a renewed token, it doesn't: in the lab, `argocd-mcp` kept working after the browser
logged out, and ssoxy keeps renewing its token as long as a call lands in each token's last
5 minutes. So:

- To end the agent's access, stop the MCP server. ssoxy keeps the renewed token only in memory.
- An admin who changes the account's password revokes all of its tokens, ssoxy's included
  ([`Parse`](https://github.com/argoproj/argo-cd/blob/v3.6.3/util/session/sessionmanager.go#L326-L327)).

This covers local accounts, whose tokens Argo CD renews itself. What a logout does to an SSO token
that Argo CD refreshed is untested.

## Things to know about argocd-mcp

- Every tool takes an optional `argocdBaseUrl` argument. If the model passes your real Argo CD URL
  there, the call fails with `Missing required ArgoCD API token for base URL`, because `argocd-mcp`
  only sends its token to `ARGOCD_BASE_URL`, ssoxy's local URL. The token stays safe, but tell the
  model to leave the argument out.
- `argocd-mcp`'s advice to set `NODE_TLS_REJECT_UNAUTHORIZED` for private certificates doesn't
  apply: it talks plain HTTP to ssoxy on `127.0.0.1`, and ssoxy checks Argo CD's certificate against
  your system's trust store.
- Argo CD answers `403 permission denied` for an application that doesn't exist, even for `admin`,
  so as not to reveal which applications exist
  ([API docs](https://argo-cd.readthedocs.io/en/stable/developer-guide/api-docs/#how-to-avoid-403-errors-for-missing-applications)).
  A misspelled application name can look like an access problem. ssoxy passes that 403 on as Argo CD
  sent it.
- `get_application_workload_logs` wasn't tested: the lab's Kubernetes has no nodes, so its pods
  never start. It reads Argo CD's answer as a stream of JSON lines and drops a last line with no
  newline ([`requestStream`](https://github.com/argoproj-labs/mcp-for-argocd/blob/v0.9.0/src/argocd/http.ts#L46-L83)),
  so when the session ends it returns `[]`, and the model never sees ssoxy's message.
