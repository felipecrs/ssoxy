# ADR 0013: A command keeps its own `Authorization` behind ssoxy

Status: accepted (2026-12-03). Amended by ADR 0018 (2026-12-04): `{proxy}` also carries HTTPS through a per-run CA (`{ca}`), and passes requests to other hosts through without the session.

## Context

ssoxy's proxy wants its per-run token in `Authorization` on every request, and removes that header
before the request goes to the site. A command that has to send its own credentials to the app
behind the identity-aware proxy cannot do both in one header: a Kubernetes API token for `kubectl`,
a Grafana service account token, an Argo CD API token, a GitHub Enterprise token for `gh`. The app
accepts the browser's session for the identity-aware proxy, but its API wants its own token. ADR
0012 left this out.

### How identity-aware proxies treat the two headers

| Proxy | Its own credential | The app's `Authorization` |
|-------|--------------------|---------------------------|
| [Google IAP](https://docs.cloud.google.com/iap/docs/authentication-howto#authenticate-proxy-header) | The browser's `GCP_IAP_AUTH_TOKEN` cookie; for programs, a Google ID token, access token or service account JWT in `Authorization` or `Proxy-Authorization` | With a valid credential in `Proxy-Authorization`, IAP passes `Authorization` to the app unread, and always strips `Proxy-Authorization`. Without one, it "continues to process the Authorization header". What it does with an app's `Authorization` beside a session cookie is not documented, and not tested here |
| [Cloudflare Access](https://developers.cloudflare.com/cloudflare-one/access-controls/service-credentials/service-tokens/) | The `CF_Authorization` cookie; service tokens in `CF-Access-Client-Id` and `CF-Access-Client-Secret` | Passed on. Access reads `Authorization` only when an app sets `read_service_tokens_from_header` to it |
| [oauth2-proxy](https://oauth2-proxy.github.io/oauth2-proxy/configuration/overview/) | Its session cookie; a JWT bearer token only with `--skip-jwt-bearer-tokens` | In auth-request mode (nginx `auth_request`, Caddy `forward_auth`), the app's request keeps it. As the reverse proxy itself, `--pass-basic-auth` (on by default) puts a Basic header of its own in its place, and `--skip-auth-strip-headers` (on by default) drops the client's |
| [Pomerium](https://www.pomerium.com/docs/reference/bearer-token-format) | Its cookie; `Authorization: Pomerium <jwt>`, `Authorization: Bearer Pomerium-<jwt>` or `X-Pomerium-Authorization` | `bearer_token_format: default` passes a `Bearer` token on unchanged. With `jwt`, a cookie and a bearer token together are a 400 |

So the identity-aware proxies let the app's own `Authorization` through beside their session, and
Google IAP documents `Proxy-Authorization` for exactly this case. ssoxy was the hop that dropped it.

### What the tools can do

Two ways to carry ssoxy's token outside `Authorization`: (A) a header the tool adds, here
`Proxy-Authorization`, or (B) ssoxy as the tool's HTTP proxy, with the token as the proxy URL's
password, which the HTTP client sends as `Proxy-Authorization: Basic` by itself. B needs the tool to
take an `http://` URL for the site, since ssoxy can't read an HTTPS tunnel (`CONNECT`).

| Tool | (A) adds a header | (B) takes a proxy URL with credentials | `http://` site URL |
|------|-------------------|----------------------------------------|--------------------|
| `kubectl` | no: a kubeconfig has no header field | `HTTP_PROXY`, and the kubeconfig's [`proxy-url`](https://github.com/kubernetes/client-go/blob/master/tools/clientcmd/api/types.go) | `--server http://…`, but then it sends no credentials: client-go adds the kubeconfig's user only when the server is `https://` ([`IsConfigTransportTLS`](https://github.com/kubernetes/client-go/blob/master/rest/config.go)) |
| [`gh`](https://cli.github.com/manual/gh_help_environment) | only `gh api -H`, in arguments | `HTTPS_PROXY` | no: it builds `https://<GH_HOST>/api/v3` itself |
| [grafanactl](https://github.com/grafana/grafanactl/blob/main/internal/httputils/client.go) | no | `HTTP_PROXY` (`http.ProxyFromEnvironment`) | `GRAFANA_SERVER` |
| [mcp-grafana](https://github.com/grafana/mcp-grafana/blob/main/docs/sources/configure/multi-organization-and-headers.md) | `GRAFANA_EXTRA_HEADERS`, a JSON object | `HTTP_PROXY` (`http.DefaultTransport`) | `GRAFANA_URL` |
| [TeamCity CLI](https://github.com/JetBrains/teamcity-cli/blob/main/api/headers.go) | `TEAMCITY_HEADER_PROXY_AUTHORIZATION` (`_` becomes `-`) | `HTTP_PROXY` (Go) | `TEAMCITY_URL` |
| argocd-mcp (Node.js) | no | `HTTP_PROXY` with `NODE_USE_ENV_PROXY=1` (`fetch` from Node.js v22.21.0 and v24.0.0; [Node.js docs](https://nodejs.org/learn/http/enterprise-network-configuration)) | `ARGOCD_BASE_URL` |
| curl | `--variable` and `--expand-header` | `http_proxy` (curl reads only the lowercase name for `http://`) | yes |
| Jenkins CLI | no | not found among its options | `JENKINS_URL` |
| Jenkins' MCP plugin | through `ssoxy-cookies mcp`, whose bridge sends no header of the user's | no | n/a |

B reaches every tool A reaches, and grafanactl and argocd-mcp besides. `kubectl`, `gh` and the
Jenkins tools get neither: `kubectl` and `gh` only send their token over HTTPS, which ssoxy can't
read.

### How HTTP clients behave

Measured on Windows 11 against a local server that logs the request and answers with a chosen
status: Go 1.27 `net/http`, Node.js 26.14 `fetch` (undici), curl 8.23 and Python 3.15 `urllib`.

| | Go | Node.js `fetch` | curl | Python |
|-|----|-----------------|------|--------|
| A `Proxy-Authorization` set by hand on a direct request | sent | sent | sent | sent |
| Credentials of an `HTTP_PROXY` URL, for an `http://` URL | `Proxy-Authorization: Basic`, absolute-form request line, `Host` of the site | the same, with `NODE_USE_ENV_PROXY=1` | the same (`-x`, `http_proxy`) | the same |
| A 407 answer | returned to the caller | `fetch failed`, the body lost, direct or through the proxy | returned | `HTTPError` 407 |
| A refused `CONNECT` | the error is the reason phrase alone | `fetch failed`, cause `Request was cancelled.` | `CONNECT tunnel failed, response 501` | status and reason phrase |
| The proxy URL's password in a connection error | not printed | not printed | not printed | not printed |

## Decision

Both: ssoxy takes its token in `Proxy-Authorization` as well as in `Authorization` (A), and can be
the command's HTTP proxy through a new placeholder, `{proxy}` (B). B's requests carry the token in
`Proxy-Authorization`, so A is the rule B needs anyway, applied to requests made at `{url}` too.

### The token in either header

ssoxy accepts its token in `Authorization` or `Proxy-Authorization`, in the forms it took before:
`Bearer <token>`, `<scheme> <token>`, or the password of `Basic` with any user name. Any field of
either header is enough, and a request that carries it in none is refused as before. Then:

- `Proxy-Authorization` never reaches the site: it is hop-by-hop, and ssoxy dropped it before too.
- Every `Authorization` field that contains the token is removed, whatever its form: as written,
  or Base64-encoded in any of its words. Any other `Authorization` field is the command's own and
  goes to the site as sent.
- A wrong `Proxy-Authorization` beside the token in `Authorization` is dropped, as it was. Such a
  command worked before (the header was another proxy's credentials, which never left ssoxy) and
  keeps working.
- With `--allow-anonymous`, a request is anonymous only when it has neither header and is made at
  `{url}`. A request with the token in `Proxy-Authorization` alone gets the session, and one with
  a wrong token in either header is refused. A request to ssoxy as a proxy is never anonymous:
  `{proxy}` gives the command the token, and a client that sends it only when challenged gets the
  407 below. Otherwise .NET's first request would go out without the session, and never send
  the token.

Existing configurations send the token in `Authorization`, which ssoxy still removes, so the site
sees what it saw before.

### Refusals: a 403, and a 407 that asks for the proxy's password

A request without the token gets a 403 with ssoxy's `bad_token` message, which reaches every client
with its body, as it did. A 407 is the status meant for proxy credentials, but Node.js's `fetch`
turns it into a network error and drops the body that says what is wrong, so argocd-mcp and every
other Node.js MCP server would report `fetch failed`. A 401 means a login to MCP hosts (mcp-remote
starts its OAuth sign-in), to `kubectl` ("You must be logged in to the server"), and to ssoxy's own
bridge.

One case gets a 407 with `Proxy-Authenticate: Basic realm="ssoxy"`: a request made to ssoxy as a
proxy (`http://ssoxy.invalid`, below) with no `Proxy-Authorization` at all. .NET's `HttpClient`
sends a proxy URL's password only in answer to that challenge. Java reads no proxy variables, and
its `Authenticator` also answers only a challenge (not measured). Node.js, Go, curl and Python send
the password with the first request, so they never get this 407. A wrong token still gets the 403.

### `{proxy}`: ssoxy as the command's HTTP proxy

In an `--env` value, `{proxy}` becomes `http://ssoxy:<token>@127.0.0.1:<port>`. Like `{token}`,
ssoxy refuses it in the command's arguments, which other users can read. It stands in for both
`{url}` and `{token}` in the check that the command can reach the proxy.

```sh
ARGOCD_API_TOKEN=<its own token> ssoxy-cookies run https://argocd.example.org --browser chrome \
  --env 'HTTP_PROXY={proxy}' --env NO_PROXY= --env no_proxy= \
  --env NODE_USE_ENV_PROXY=1 --env ARGOCD_BASE_URL=http://ssoxy.invalid -- argocd-mcp stdio
```

The command addresses the site as `http://ssoxy.invalid`, followed by the site's path as with
`{url}`. Its HTTP client sends ssoxy the request with the full URL in the request line and the token
in `Proxy-Authorization`. ssoxy answers for that name on port 80 besides its own
`127.0.0.1:<port>`, and for nothing else: another host gets the 403 `bad_host`, which doesn't name
the site, so ssoxy can't be used to reach other sites. It adds the session and sends the request to
the site over HTTPS, as it does for requests at `{url}`. A redirect to the site comes back as
`http://ssoxy.invalid`, so the command follows it through ssoxy again.

Whether a request goes through ssoxy is up to the command's HTTP client. RFC 6761 reserves
`.invalid` as a name that doesn't resolve, so a client that skips its proxy, because it ignores
`HTTP_PROXY` (Node.js before v22.21.0, or without `NODE_USE_ENV_PROXY`) or a `NO_PROXY` entry
matches, fails at the DNS lookup and sends nothing.

curl reads only the lowercase `http_proxy`, curl, Python and Node.js prefer it when both are set,
and Go prefers `HTTP_PROXY`. So when an `--env` `http_proxy`, in either spelling, has `{proxy}`,
ssoxy sets the other spelling to the same value, unless `--env` sets it too. Otherwise a proxy the
command inherits in the other spelling would get its requests in plain text, its own token
included. Windows has one variable whatever the case, so there it changes nothing. The recipes
clear `NO_PROXY` and `no_proxy` too, so an inherited `*` doesn't send the command around ssoxy;
ssoxy puts back `127.0.0.1,localhost`.

`CONNECT` gets a 501 whose reason phrase says to use `http://ssoxy.invalid` as the site's URL, since
Go and Python show nothing else of a refused tunnel (Node.js and curl show neither the phrase nor
the body). `{proxy}` is meant for `HTTP_PROXY` only: with `HTTPS_PROXY` unset, the command's HTTPS
requests to other hosts go out directly, as without ssoxy.

### A 401 to the command's own credentials

Behind an identity-aware proxy, a 401 is how Google IAP answers an expired session to a request
that isn't a page load, and oauth2-proxy answers a JSON client the same way, so ssoxy takes a 401 for
an expired session and opens the login page. When the command sent its own `Authorization`, the 401
may instead be the app refusing that token. ssoxy then re-reads the session once and retries, and if
the answer is still a 401 passes it on with a hint to log in at the site if the session is what
expired, without opening the login page.

The checks against web pages are unchanged: a request with `Origin` or `Sec-Fetch-Site` is refused
before the token is looked at. A web page can't make a browser send a request in absolute form to
`127.0.0.1`, and one that sends `Host: ssoxy.invalid` still needs the token.

### Recipes

The tool's own token stays where the tool reads it, never in ssoxy's `--env` or arguments: in its
own config file, or in the MCP host's `env` block, which the command inherits through ssoxy. The
Argo CD and Grafana recipes (https://ssoxy.felipecrs.com/recipes/mcp-servers/) show one configuration each.

## Alternatives considered

- A alone leaves out grafanactl and argocd-mcp, which can't add a header.
- B alone would cost as much: its requests need the same rule. A also serves a tool that adds a
  header but doesn't take a proxy from its environment.
- Authenticating the connecting process instead of a token. ssoxy would map the TCP connection to
  a PID (`/proc/net/tcp` and `/proc/*/fd` on Linux, `GetExtendedTcpTable` on Windows, nothing public
  for TCP on macOS) and then check that the PID descends from the command. Parent links don't hold:
  Linux reparents an orphan to init or a subreaper, Windows keeps a parent PID that may have been
  reused, and a PID can be reused between the lookup and the request. That is three per-OS
  implementations of a check weaker than a 256-bit token. Rejected.
- Reading `CONNECT` tunnels by minting a local CA, the only way to reach `kubectl` and `gh`. Each
  tool would have to trust it in its own way (`SSL_CERT_FILE`, `NODE_EXTRA_CA_CERTS`, a kubeconfig's
  CA), and the CA's key would be a new secret to guard. Not now.
- A 407 for every refusal of a missing or wrong token: Node.js's `fetch`, above.
- The site's own URL with `http://` in place of `https://` as the address through ssoxy. A
  command that skipped its proxy would send its request, its own token included, straight to the
  site over plain HTTP.

## Consequences

- The site now gets a command's own `Authorization` when the token comes in `Proxy-Authorization`.
  It never gets the token, in either header.
- With `HTTP_PROXY={proxy}` and `NO_PROXY` cleared, every `http://` request of the command and its
  children goes to ssoxy, which refuses any host but `ssoxy.invalid`.
- A command that skips its proxy fails at the DNS lookup only while the resolver answers `.invalid`
  with NXDOMAIN, as RFC 6761 asks. A search domain with a wildcard record, or a resolver that
  rewrites NXDOMAIN, could give `ssoxy.invalid` an address.
- ssoxy sets an `http_proxy` spelling the user didn't ask for. A user who wants the other spelling
  to point elsewhere says so with `--env`.
- A command that sends its own `Authorization` no longer gets the login page opened when the
  identity-aware proxy answers an expired session with a 401, as Google IAP does to requests that
  aren't page loads. It gets the 401, and ssoxy's hint names the login URL. A redirect to the
  identity provider still opens it.
- The command sees the token in its `HTTP_PROXY`. A tool that prints its proxy URL prints the token,
  which works only for this run, on this machine. The four clients above leave it out of their
  errors.
- `kubectl`, `gh` and the Jenkins tools still can't send their own credentials through ssoxy.
  Jenkins' MCP plugin would need `ssoxy-cookies mcp` to send a header of the user's, a follow-up for
  the bridge.
- The `host:port` placeholder `argocd` needs (ADR 0012) is still left out.

## Verification

`crates/core/src/proxy/mod.rs` tests that the token works in any field of either header, that the
command's own `Authorization` reaches the site and the token never does, in any of the forms above,
that requests without it are refused (with the 407 for a proxy request without credentials),
`--allow-anonymous`, the forward-proxy requests and redirects, other hosts, `CONNECT`, and that a
401 to the command's own credentials opens no login page and keeps its body. `crates/core/src/run.rs`
tests `{proxy}`, and that it goes in both `http_proxy` spellings.

The 407 was measured with PowerShell 7.7 on .NET 11 (`Invoke-WebRequest` on Windows 11, through
`HTTP_PROXY={proxy}` to `http://ssoxy.invalid/data`, a local site that echoes the request): with the
challenge, the site got the command's `Authorization` and no `Proxy-Authorization`; answered a 403
instead, `Invoke-WebRequest` failed with "Response status code does not indicate success: 403
(Forbidden)", having sent no credentials. With `--allow-anonymous`, before a proxy request without
credentials got the 407, the same `Invoke-WebRequest` without an `Authorization` of its own reached
the site without the session cookie; with the 407, it got the session.

The SSO lab (`e2e/sso`, [docs/e2e-tests.md](../e2e-tests.md#the-sso-lab)) runs the tools through
`ssoxy-cookies run` with Chromium on Linux. Its IAP stand-in, oauth2-proxy in auth-request mode
behind Caddy's `forward_auth`, passes the app's `Authorization` on beside the session cookie, as
Google IAP does with a credential in `Proxy-Authorization`: Argo CD behind it took the admin's API
token from requests whose only cookie was the stand-in's.

| Scenario | Tool, and how it sends ssoxy's token | What ran | Result |
|---|---|---|---|
| `argocd-iap-own-token` | `argocd-mcp` 0.9.0 on Node.js 26, through `{proxy}` (B), set up as the recipe says | Signed in to the IAP stand-in only; `list_applications`, `get_application` and a sync of `guestbook`, with the local admin's API token in `ARGOCD_API_TOKEN` and a logging listener in the inherited `http_proxy` | Argo CD records the sync as `admin`'s. The listener got nothing |
| `argocd-iap-own-token` | `argocd-mcp`, `HTTP_PROXY={proxy}` alone, as the recipe has it now | `list_applications`, with the listener in the inherited `http_proxy` | Works; the listener got nothing. Before ssoxy set `http_proxy` too, the listener got `GET http://ssoxy.invalid/api/v1/applications` with the admin's token |
| `argocd-iap-own-token` | curl, through `{proxy}` with a wrong Argo CD token | `GET /api/v1/applications` | Argo CD's 401 with its JSON body, as sent; no login page |
| `argocd-iap-own-token` | `argocd-mcp` and `node -e "fetch(…)"` without `NODE_USE_ENV_PROXY` | `list_applications`, and a `fetch` of `http://ssoxy.invalid/` | `fetch failed`, cause `ENOTFOUND`. The listener got nothing |
| `argocd-iap-own-token` | curl 8.14.1, in `Proxy-Authorization` (A), then through `{proxy}` (B) | `GET /api/v1/session/userinfo` with the admin's token in `Authorization` | `{"loggedIn":true,"username":"admin"}` both ways. Without ssoxy's token, 403 with ssoxy's `bad_token` message. With `--noproxy '*'`, exit 6: `Could not resolve host: ssoxy.invalid` |
| `sso-own-token` | mcp-grafana 2.5.0, in `Proxy-Authorization` through `GRAFANA_EXTRA_HEADERS` (A) | Grafana's own SSO login; `create_annotation`, `get_annotations` and `search_dashboards` with an Editor service account's token | The annotation names the service account, not the lab user. Without ssoxy's token, the search gets a 403 |
| `argocd-iap`, `iap`, `sso` | The tools' existing configurations, the token in `Authorization` | Unchanged scenarios, logout and new login included | Pass |

`kubectl` was tried too, against k3s's API behind the stand-in with a static token, through
`{proxy}` and `--server http://…`: k3s answered 401, since client-go sent no token to an `http://`
server.

Not tested: Google IAP itself, Cloudflare Access and Pomerium; an identity-aware proxy session
that expires while a command sends its own token; grafanactl and the TeamCity CLI, which use Go's
HTTP client as mcp-grafana does; Java; Windows and macOS clients against the lab.
