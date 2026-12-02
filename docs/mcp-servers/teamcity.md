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
