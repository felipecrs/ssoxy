# Alertmanager

[alertmanager-mcp-server](https://github.com/ntk148v/alertmanager-mcp-server) works through
`ssoxy-cookies` when Alertmanager sits behind a login proxy such as
[oauth2-proxy](https://oauth2-proxy.github.io/oauth2-proxy/). It can list alerts and create and
expire silences.

```json
{
  "mcpServers": {
    "alertmanager": {
      "command": "ssoxy-cookies",
      "args": [
        "run", "https://alertmanager.example.org", "--browser", "chrome", "--token-env", "ALERTMANAGER_PASSWORD",
        "--env", "ALERTMANAGER_URL=https://alertmanager.example.org", "--env", "ALERTMANAGER_USERNAME=ssoxy", "--",
        "mise", "x", "pipx:alertmanager-mcp-server", "--", "alertmanager-mcp-server"
      ]
    }
  }
}
```

- The server has no setting for a bearer token, so the token goes as the password of
  `Authorization: Basic`. The user name can be anything: ssoxy removes the header, and only
  your session cookie reaches the login proxy.
- When the oauth2-proxy session expires, oauth2-proxy answers 401 and ssoxy opens the login
  page.

Tested on 2026-12-02 with ssoxy 0.3.0 on Linux (Chromium), Alertmanager 0.35.1 behind
oauth2-proxy 7.15.6 with Dex as the identity provider, and alertmanager-mcp-server 1.3.1:
`get_alerts`, `get_status`, `get_alert_groups`, `post_silence` and `delete_silence`.
