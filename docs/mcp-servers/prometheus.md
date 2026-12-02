# Prometheus

[prometheus-mcp-server](https://github.com/pab1it0/prometheus-mcp-server) works through
`ssoxy-cookies` when Prometheus sits behind a login proxy such as
[oauth2-proxy](https://oauth2-proxy.github.io/oauth2-proxy/).

```json
{
  "mcpServers": {
    "prometheus": {
      "command": "ssoxy-cookies",
      "args": [
        "run", "https://prometheus.example.org", "--browser", "chrome", "--token-env", "PROMETHEUS_TOKEN",
        "--env", "PROMETHEUS_URL=https://prometheus.example.org", "--env", "PROMETHEUS_DISABLE_LINKS=true", "--",
        "mise", "x", "pipx:prometheus-mcp-server", "--", "prometheus-mcp-server"
      ]
    }
  }
}
```

- `PROMETHEUS_TOKEN` makes the server send `Authorization: Bearer`. Leave `PROMETHEUS_USERNAME`
  and `PROMETHEUS_PASSWORD` unset.
- `PROMETHEUS_DISABLE_LINKS=true` drops the Prometheus UI links from query results. The server
  builds them from `PROMETHEUS_URL`, which ssoxy has replaced with its local URL, so they would
  point at the proxy and not open in a browser.
- When the oauth2-proxy session expires, oauth2-proxy answers 401 and ssoxy opens the login
  page.

Tested on 2026-12-02 with ssoxy 0.3.0 on Linux (Chromium), Prometheus 3.16.0 behind
oauth2-proxy 7.15.6 with Dex as the identity provider, and prometheus-mcp-server 1.6.2:
`execute_query`, `list_metrics` and `get_targets`, also from Claude Code.
