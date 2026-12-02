# Grafana

[mcp-grafana](https://github.com/grafana/mcp-grafana), Grafana's official MCP server, works through
`ssoxy-cookies` with a Grafana you log in to through single sign-on: behind an identity-aware proxy
such as Google IAP, or with Grafana's own SSO login. Verified with mcp-grafana 2.4.0 and Grafana
13.3.2 in the [SSO lab](../e2e-tests.md#the-sso-lab).

## Configuration

```json
{
  "mcpServers": {
    "grafana": {
      "command": "ssoxy-cookies",
      "args": [
        "run", "https://grafana.example.org", "--browser", "chrome",
        "--token-env", "GRAFANA_SERVICE_ACCOUNT_TOKEN",
        "--env", "GRAFANA_URL=https://grafana.example.org", "--",
        "mise", "x", "github:grafana/mcp-grafana", "--", "mcp-grafana"
      ]
    }
  }
}
```

mcp-grafana reads Grafana's URL from `GRAFANA_URL` and a token from `GRAFANA_SERVICE_ACCOUNT_TOKEN`,
which it sends as `Authorization: Bearer`. ssoxy puts its per-run token in that variable and its
proxy's URL in `GRAFANA_URL`, so mcp-grafana talks to Grafana as you, with your browser's session.
You need no service account. mise's github backend installs mcp-grafana from its GitHub releases on
first use; add `@<version>` to pin one.

Use the URL you open Grafana at, including its sub path if it has one
(`https://example.org/grafana`). mcp-grafana's tools are limited by your Grafana role, as in the
browser.

## Which method

`ssoxy-cookies` is the method the lab verified, on Linux. Where it cannot read your browser's cookies
(Chrome and Edge on Windows, see [Supported browsers](../../README.md#supported-browsers)), the other
cookie methods, `ssoxy-extension` and `ssoxy-devtools`, take the same arguments; they were not tested
with Grafana. `ssoxy-ui` does not fit: it sends only GET requests, and mcp-grafana queries
datasources and writes annotations with POST.

## The first 30 seconds after you log in

Chrome writes cookies to disk about 30 seconds after they change (28 to 30 seconds in the lab), and
ssoxy reads them from disk. Until then, ssoxy finds no session and says so. When you log in again
while it runs, it keeps answering with its "log in" message for those 30 seconds, then works without
a restart.

## Keep a Grafana tab open

<!-- TODO: drop this section once https://github.com/felipecrs/ssoxy/issues/27 is fixed. -->

This applies when you log in to Grafana itself. Behind an identity-aware proxy that signs you in to
Grafana with a JWT header, Grafana keeps no session cookie of its own and there is nothing to rotate.

Grafana rotates the session token every 10 minutes by default (`token_rotation_interval_minutes`),
and only its web page does the rotating. With a Grafana tab open, the page rotates the token and
ssoxy picks up the new cookie: in the lab, 15 calls over 5 minutes of 2-minute rotations all worked.
With no Grafana tab open, ssoxy's calls fail with its "log in" message once the interval passes,
although the session is still valid. Opening Grafana in the browser rotates it without a new login,
and ssoxy works again once Chrome writes the new cookie.

## An expired session reads as a JSON error

<!-- TODO: rewrite once https://github.com/felipecrs/ssoxy/pull/20 is merged: ssoxy then answers JSON. -->

When your session ends, ssoxy answers 401 with a plain-text message, and mcp-grafana tries to parse it
as JSON, so the agent sees an error such as `invalid character 's' looking for beginning of value`.
ssoxy's own message ("session for ... expired: log in in your browser") is on its stderr and in its
desktop notification, and ssoxy opens the login page for you. Log in, and the next call works.

## Google IAP's cookie lasts as long as the browser

IAP's `__Host-GCP_IAP_AUTH_TOKEN_*` is a session cookie. Chrome keeps it on disk while it runs and
after you quit, so ssoxy can use it with the browser closed. The next time Chrome starts, it deletes
it, and you log in to IAP again, unless Chrome's "On startup" setting is "Continue where you left
off".
