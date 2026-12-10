# Prometheus

<!-- Copied from site/src/content/docs/recipes/mcp-servers/prometheus.md: edit that page, then run `SSOXY_WRITE_SKILLS=1 cargo test -p ssoxy-webtools skills`. -->

[prometheus-mcp-server](https://github.com/pab1it0/prometheus-mcp-server) works through
ssoxy when Prometheus sits behind a login proxy such as
[oauth2-proxy](https://oauth2-proxy.github.io/oauth2-proxy/).

Install it once, globally, and add `@1.6.2` to pin the version tested. The [project](https://github.com/pab1it0/prometheus-mcp-server) has
its own install instructions, and [Install the tools ssoxy runs](../install-tools.md) covers the `PATH` your MCP host needs:

```sh
mise use -g uv pypi:prometheus-mcp-server
```

mise's Python backend needs uv or pipx, and `uv` in the command installs it.

Allow the site once, so ssoxy may use your session there: `ssoxy allow add prometheus.example.org` ([why](https://ssoxy.felipecrs.com/guides/connect-a-tool/)). Then add the server to your MCP host:

```json
{
  "mcpServers": {
    "prometheus": {
      "command": "ssoxy",
      "args": [
        "run", "https://prometheus.example.org", "--mcp", "--env", "PROMETHEUS_TOKEN={token}",
        "--env", "PROMETHEUS_URL={url}", "--env", "PROMETHEUS_DISABLE_LINKS=true", "--", "prometheus-mcp-server"
      ]
    }
  }
}
```

`PROMETHEUS_DISABLE_LINKS=true` drops the Prometheus UI links from query results. The server
builds them from `PROMETHEUS_URL`, which holds ssoxy's local URL, so they would
point at the proxy and not open in a browser.

Tested on 2026-12-02 on Linux (Chromium), Prometheus 3.16.0 behind
oauth2-proxy 7.15.6 with Dex as the identity provider, and prometheus-mcp-server 1.6.2:
`execute_query`, `list_metrics` and `get_targets`, also from Claude Code.
