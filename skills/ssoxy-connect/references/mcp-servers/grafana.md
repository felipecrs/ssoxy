# Grafana

<!-- Copied from site/src/content/docs/recipes/mcp-servers/grafana.md: edit that page, then run `SSOXY_WRITE_SKILLS=1 cargo test -p ssoxy-webtools skills`. -->

[mcp-grafana](https://github.com/grafana/mcp-grafana), Grafana's official MCP server, works through
ssoxy with a Grafana you log in to through single sign-on: behind an identity-aware proxy
such as Google IAP, or with Grafana's own SSO login. Verified with mcp-grafana 2.5.0 and Grafana
13.3.2 in the [SSO lab](https://github.com/felipecrs/ssoxy/blob/master/docs/e2e-tests.md#the-sso-lab).

## Install

Install mcp-grafana once, globally. Add `@2.4.0` to pin the version tested, or see the project's
[README](https://github.com/grafana/mcp-grafana#readme) for other ways, and
[Install the tools ssoxy runs](../install-tools.md) for the `PATH` your MCP host needs:

```sh
mise use -g github:grafana/mcp-grafana
```

## Configuration

Allow the site once, so ssoxy may use your session there: `ssoxy allow add grafana.example.org` ([why](https://ssoxy.felipecrs.com/guides/connect-a-tool/)). Then add the server to your MCP host:

```json
{
  "mcpServers": {
    "grafana": {
      "command": "ssoxy",
      "args": [
        "run", "https://grafana.example.org", "--mcp",
        "--env", "GRAFANA_SERVICE_ACCOUNT_TOKEN={token}",
        "--env", "GRAFANA_URL={url}", "--", "mcp-grafana"
      ]
    }
  }
}
```

mcp-grafana reads Grafana's URL from `GRAFANA_URL` and a token from `GRAFANA_SERVICE_ACCOUNT_TOKEN`,
which it sends as `Authorization: Bearer`. ssoxy puts its per-run token in that variable and its
proxy's URL in `GRAFANA_URL`, so mcp-grafana talks to Grafana as you, with your browser's session.
You need no service account.

When Grafana lives under a sub path, give the URL you open it at as the site
(`https://example.org/grafana`) and add the path after `{url}` (`GRAFANA_URL={url}/grafana`).
mcp-grafana's tools are limited by your Grafana role, as in the browser.

## With a service account token of your own

To act as a service account instead of as you, while your session still gets you past the login in
front of Grafana, give mcp-grafana the account's token as usual, and ssoxy's token in
`Proxy-Authorization` through `GRAFANA_EXTRA_HEADERS`:

```json
{
  "mcpServers": {
    "grafana": {
      "command": "ssoxy",
      "args": [
        "run", "https://grafana.example.org", "--mcp",
        "--env", "GRAFANA_EXTRA_HEADERS={\"Proxy-Authorization\":\"Bearer {token}\"}",
        "--env", "GRAFANA_URL={url}", "--", "mcp-grafana"
      ],
      "env": { "GRAFANA_SERVICE_ACCOUNT_TOKEN": "<the service account's token>" }
    }
  }
}
```

ssoxy takes its token from `Proxy-Authorization` and passes mcp-grafana's `Authorization` on.
Grafana checks a token before a session cookie, so the calls are the service account's. Behind
Google IAP with Grafana's JWT login, Grafana takes IAP's JWT first and the token makes no
difference. Tested in the SSO lab with Grafana's own SSO login and mcp-grafana 2.5.0 (scenario
`sso-own-token`): the annotation mcp-grafana created names the service account, and without ssoxy's
token ssoxy refuses the call. See [ADR 0013](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0013-proxy-authorization.md).

## Which method

The lab verified the cookies method, on Linux: add `"--method", "cookies", "--browser", "<name>"`
to the configs above to run it that way. It can't read Chrome and Edge on Windows (see
[Supported browsers](https://ssoxy.felipecrs.com/reference/browsers/)). The configs use the extension method,
the default, which was not tested with Grafana.

## The first 30 seconds after you log in

This applies only with `--method cookies`, which reads cookies from disk; the extension method,
the default, reads the running browser's cookies at once. Chrome writes cookies to disk about 30
seconds after they change (28 to 30 seconds in the lab). Until then, ssoxy finds no session and says so. When you log in again
while it runs, it keeps answering with its "log in" message for those 30 seconds, then works without
a restart.

## Session token rotation

This applies when you log in to Grafana itself. Behind an identity-aware proxy that signs you in to
Grafana with a JWT header, Grafana keeps no session cookie of its own and there is nothing to rotate.

Grafana rotates the session token every 10 minutes by default (`token_rotation_interval_minutes`)
and leaves the rotating to the client: once the interval passes, it answers API calls with a 401
`session.token.rotate` until the client calls `POST /api/user/auth-tokens/rotate`. ssoxy makes that
call itself, as Grafana's web page does, under the same sub path as the failed call. It keeps the
new cookie to itself and retries, so mcp-grafana keeps working with no Grafana tab open.

Grafana also accepts the token from before the current one, so the browser and ssoxy can take
turns. With a Grafana tab open in the lab, the page rotated its token 3 times and ssoxy 2 times in 5
minutes, and both stayed logged in.

With no Grafana page open, the browser has to log in to Grafana again after ssoxy's second
rotation, which drops the token the browser holds. Grafana counts each interval from the token's
last rotation, so that takes one to two rotation intervals of ssoxy use (10 to 20 minutes by
default). It's one when the browser last rotated more than an interval before ssoxy's first call,
for example after a login the day before. It happens sooner when more than one ssoxy, such as two MCP hosts each running
mcp-grafana, uses the same Grafana session. In the lab, the browser was still logged in after one
of ssoxy's rotations and logged out after two. With single sign-on, logging in again is often just
a redirect through your identity provider.

Until the browser is logged out this way, it and ssoxy share one Grafana session, and signing out
in the browser signs ssoxy out too. Once the browser logs in again, they hold separate sessions:
signing out in the browser no longer ends ssoxy's access, which lasts until ssoxy exits, Grafana's
session lifetime runs out, or you revoke it under Profile > Sessions.

## When the session expires

ssoxy answers 401 with JSON, and mcp-grafana hands it to the agent as a tool error such as
`[GET /search][401] searchUnauthorized {"error":"session_expired","message":"ssoxy: the session
for ... expired; log in at ..."}`. ssoxy also prints the message on its stderr, shows a desktop
notification and opens the login page. Log in, and the next call works.

## Google IAP's cookie lasts as long as the browser

IAP's `__Host-GCP_IAP_AUTH_TOKEN_*` is a session cookie. Chrome keeps it on disk while it runs and
after you quit, so ssoxy can use it with the browser closed. The next time Chrome starts, it deletes
it, and you log in to IAP again, unless Chrome's "On startup" setting is "Continue where you left
off".
