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
        "mise", "x", "uv", "pypi:mcp-jenkins", "--", "mcp-jenkins", "--no-jenkins-session-singleton"
      ]
    }
  }
}
```

- The token goes as the Basic password, so the user name can be anything, and every tool acts
  as you.
- Writes such as `build_item` work because mcp-jenkins gets a CSRF crumb from `/crumbIssuer`
  with your session. By default mcp-jenkins is meant to cache the crumb. After a Jenkins
  restart a cached crumb gets a 403, which ssoxy reports as an expired session, so mcp-jenkins
  never retries with a fresh one. `--no-jenkins-session-singleton` makes it fetch a new crumb
  for every tool call, one more request each.
- The tools include `run_groovy_script`, which runs any Groovy script if your account is an
  admin; add `--read-only` to mcp-jenkins' arguments to keep only the tools that read.
- Jenkins forgets every session when it restarts. If your login page has "Keep me signed in",
  tick it: the remember-me cookie survives a restart.
- The endpoint of Jenkins' own MCP Server plugin (`/mcp-server/mcp`) doesn't work through
  ssoxy. The plugin lets a POST skip the crumb check only when it carries an `Authorization`
  header, which ssoxy removes, so Jenkins answers 403.

Tested on 2026-12-02 with ssoxy 0.3.0 on Linux (Chromium), Jenkins 2.580.3 with its own user
database, and mcp-jenkins 3.6.0: `get_all_items`, `build_item` (also after restarting Jenkins
under a running server, with and without `--no-jenkins-session-singleton`) and
`get_all_queue_items`.
