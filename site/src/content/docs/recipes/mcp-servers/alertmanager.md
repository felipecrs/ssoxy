---
title: "Alertmanager"
description: "alertmanager-mcp-server through ssoxy: list alerts and manage silences."
---

[alertmanager-mcp-server](https://github.com/ntk148v/alertmanager-mcp-server) works through
ssoxy when Alertmanager sits behind a login proxy such as
[oauth2-proxy](https://oauth2-proxy.github.io/oauth2-proxy/). It can list alerts and create and
expire silences.

```json
{
  "mcpServers": {
    "alertmanager": {
      "command": "ssoxy",
      "args": [
        "run", "https://alertmanager.example.org", "--mcp", "--env", "ALERTMANAGER_PASSWORD={token}",
        "--env", "ALERTMANAGER_URL={url}", "--env", "ALERTMANAGER_USERNAME=ssoxy", "--",
        "mise", "x", "uv", "pypi:alertmanager-mcp-server", "--", "alertmanager-mcp-server"
      ]
    }
  }
}
```

The server has no setting for a bearer token, so the token goes as the Basic password and the
user name can be anything.

Tested on 2026-12-02 with ssoxy 0.3.0 on Linux (Chromium), Alertmanager 0.35.1 behind
oauth2-proxy 7.15.6 with Dex as the identity provider, and alertmanager-mcp-server 1.3.1 and
1.4.0: `get_alerts`, `get_status`, `get_alert_groups`, `post_silence` and `delete_silence`.
