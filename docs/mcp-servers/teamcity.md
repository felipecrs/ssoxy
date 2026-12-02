# TeamCity

TeamCity 2026.1 and later serve their own MCP server at `/app/mcp`
([TeamCity docs](https://www.jetbrains.com/help/teamcity/ai-agent-integration.html)). ssoxy's
[`mcp`](../../README.md#remote-mcp-servers) connects an MCP host to it with your TeamCity login,
so you need no access token:

```json
{
  "mcpServers": {
    "teamcity": {
      "command": "ssoxy-cookies",
      "args": ["mcp", "https://teamcity.example.org/app/mcp", "--browser", "chrome"]
    }
  }
}
```

- The tools act as you, and TeamCity offers only the ones your account may use. A user without
  admin rights got `teamcity_pipeline_get`, `teamcity_build_log`, `teamcity_rest_get` and
  `teamcity_rest_post`.
- TeamCity refuses a write made with a session unless it carries an `X-TC-CSRF-Token` header
  ([CSRF protection](https://www.jetbrains.com/help/teamcity/csrf-protection.html)), and every MCP
  message is a POST. ssoxy gets the token from `/authenticationTest.html?csrf` after the first
  refusal, as TeamCity's pages do, and sends it with every later message (see
  [CSRF tokens](../../SECURITY.md#csrf-tokens)). Its stderr says so once.
- `teamcity_rest_post` queued a personal build: TeamCity added `"personal": true` to the request.
- Commands that call TeamCity's REST API through `ssoxy-cookies run` get the same token on their
  writes.
- TeamCity's own OAuth sign-in also gives an MCP host access without a token, if the host supports
  it and nothing in front of TeamCity blocks it. ssoxy is for TeamCity behind a login proxy such as
  Google IAP or oauth2-proxy, or for a host without OAuth.
- Where `ssoxy-cookies` can't read your browser's cookies (Chrome and Edge on Windows, see
  [Supported browsers](../../README.md#supported-browsers)), `ssoxy-extension` and
  `ssoxy-devtools` take the same arguments; they were not tested with TeamCity.

Tested on 2026-12-02 with a development build of ssoxy after 0.4.1 on Linux (Chromium) and
TeamCity 2026.2.3 with its own login and a user without admin rights: `teamcity_rest_get` for
projects and the build queue, and `teamcity_rest_post` to queue a build.

## When an admin turned the built-in server off

An administrator can turn TeamCity's MCP server off with the `teamcity.ai.mcp.enabled=false`
internal property. `/app/mcp` then answers `503`, so `ssoxy-cookies mcp` fails when the host
connects. [teamcity-mcp](https://github.com/Daghis/teamcity-mcp) runs on your machine instead and
calls TeamCity's REST API, which works through `ssoxy-cookies run` with your login:

```json
{
  "mcpServers": {
    "teamcity": {
      "command": "ssoxy-cookies",
      "args": [
        "run", "https://teamcity.example.org", "--browser", "chrome", "--token-env", "TEAMCITY_TOKEN",
        "--env", "TEAMCITY_URL=https://teamcity.example.org", "--",
        "mise", "x", "npm:@daghis/teamcity-mcp", "--", "teamcity-mcp"
      ]
    }
  }
}
```

| | Built-in server turned off, through `mcp` | teamcity-mcp through `run` |
|---|---|---|
| Connect | fails: `/app/mcp` answers `503` | 35 tools |
| Read projects and the queue | | works |
| Start a build (`trigger_build`) | | works; ssoxy adds TeamCity's CSRF token |
| Log out in the browser, then back in | | the next call says to log in; the one after you do works, with no restart |

- teamcity-mcp sends `TEAMCITY_TOKEN` as `Authorization: Bearer`. That is ssoxy's token, which
  ssoxy removes, so TeamCity sees your session and every tool acts as you.
- Its default mode has 35 tools for builds, logs and tests. `--env MCP_MODE=full` adds the ones
  that manage projects, agents and VCS roots, with your rights.
- The project is no longer maintained (November 2026), and its README points to JetBrains'
  official tools.

Tested on 2026-12-02 with a development build of ssoxy after 0.4.1 on Linux (Chromium), TeamCity
2026.2.3 with the built-in server turned off and a user without admin rights, and teamcity-mcp
2.16.1: `list_projects`, `trigger_build` and `list_queued_builds`, then a logout and a login in the
browser while the server kept running. With ssoxy 0.4.1, `trigger_build` failed with TeamCity's
`403`.
