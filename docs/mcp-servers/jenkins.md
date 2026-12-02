# Jenkins

[mcp-jenkins](https://github.com/lanbaoshen/mcp-jenkins) works through `ssoxy-cookies` with
your Jenkins login, for writes as well as reads: it can list jobs and start builds.

```json
{
  "mcpServers": {
    "jenkins": {
      "command": "ssoxy-cookies",
      "args": [
        "run", "https://jenkins.example.org", "--browser", "chrome", "--token-env", "JENKINS_PASSWORD",
        "--env", "JENKINS_URL=https://jenkins.example.org", "--env", "JENKINS_USERNAME=ssoxy", "--",
        "mise", "x", "pipx:mcp-jenkins", "--", "mcp-jenkins"
      ]
    }
  }
}
```

- The user name can be anything. mcp-jenkins sends the token as the password of
  `Authorization: Basic`, ssoxy removes that header, and Jenkins sees only your session cookie,
  so every tool acts as you.
- Writes such as `build_item` work because mcp-jenkins asks `/crumbIssuer` for a CSRF crumb
  before each one, and Jenkins ties the crumb to your session.
- Jenkins forgets every session when it restarts, and ssoxy then opens the login page. If your
  login page has "Keep me signed in", tick it: the remember-me cookie survives a restart.
- The endpoint of Jenkins' own MCP Server plugin (`/mcp-server/mcp`) doesn't work through ssoxy
  yet. Its calls are POSTs without a crumb, Jenkins answers 403, and ssoxy reports that as an
  expired session.

Tested on 2026-12-02 with ssoxy 0.3.0 on Linux (Chromium), Jenkins 2.580.3 with its own user
database, and mcp-jenkins 3.6.0: `get_all_items`, `build_item` and `get_all_queue_items`.
