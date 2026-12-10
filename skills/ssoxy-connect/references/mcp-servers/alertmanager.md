# Alertmanager

<!-- Copied from site/src/content/docs/recipes/mcp-servers/alertmanager.md: edit that page, then run `SSOXY_WRITE_SKILLS=1 cargo test -p ssoxy-webtools skills`. -->

[alertmanager-mcp-server](https://github.com/ntk148v/alertmanager-mcp-server) works through
ssoxy when Alertmanager sits behind a login proxy such as
[oauth2-proxy](https://oauth2-proxy.github.io/oauth2-proxy/). It can list alerts and create and
expire silences.

Install it once, globally, and add `@1.4.0` to pin the version tested. The [project](https://github.com/ntk148v/alertmanager-mcp-server) has
its own install instructions, and [Install the tools ssoxy runs](../install-tools.md) covers the `PATH` your MCP host needs:

```sh
mise use -g uv pypi:alertmanager-mcp-server
```

mise's Python backend needs uv or pipx, and `uv` in the command installs it.

Allow the site once, so ssoxy may use your session there: `ssoxy allow add alertmanager.example.org` ([why](https://ssoxy.felipecrs.com/guides/connect-a-tool/)). Then add the server to your MCP host:

```json
{
  "mcpServers": {
    "alertmanager": {
      "command": "ssoxy",
      "args": [
        "run", "https://alertmanager.example.org", "--mcp", "--env", "ALERTMANAGER_PASSWORD={token}",
        "--env", "ALERTMANAGER_URL={url}", "--env", "ALERTMANAGER_USERNAME=ssoxy", "--", "alertmanager-mcp-server"
      ]
    }
  }
}
```

The server has no setting for a bearer token, so the token goes as the Basic password and the
user name can be anything.

Tested on 2026-12-02 on Linux (Chromium), Alertmanager 0.35.1 behind
oauth2-proxy 7.15.6 with Dex as the identity provider, and alertmanager-mcp-server 1.3.1 and
1.4.0: `get_alerts`, `get_status`, `get_alert_groups`, `post_silence` and `delete_silence`.
