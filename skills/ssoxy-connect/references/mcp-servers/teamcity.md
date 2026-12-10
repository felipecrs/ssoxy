# TeamCity

<!-- Copied from site/src/content/docs/recipes/mcp-servers/teamcity.md: edit that page, then run `SSOXY_WRITE_SKILLS=1 cargo test -p ssoxy-webtools skills`. -->

TeamCity 2026.1 and later serve their own MCP server at `/app/mcp`
([TeamCity docs](https://www.jetbrains.com/help/teamcity/ai-agent-integration.html)). ssoxy's
[`mcp`](https://ssoxy.felipecrs.com/guides/remote-mcp/) connects an MCP host to it with your TeamCity login,
so you need no access token. Allow the site once, so ssoxy may use your session there: `ssoxy allow add teamcity.example.org` ([why](https://ssoxy.felipecrs.com/guides/connect-a-tool/)). Then add the server to your MCP host:

```json
{
  "mcpServers": {
    "teamcity": {
      "command": "ssoxy",
      "args": ["mcp", "https://teamcity.example.org/app/mcp"]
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
  [CSRF tokens](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#csrf-tokens)). Its stderr says so once.
- `teamcity_rest_post` queued a personal build: TeamCity added `"personal": true` to the request.
- Commands that call TeamCity's REST API through `ssoxy run` get the same token on their
  writes.
- TeamCity's own OAuth sign-in also gives an MCP host access without a token, if the host supports
  it and nothing in front of TeamCity blocks it. ssoxy is for TeamCity behind a login proxy such as
  Google IAP or oauth2-proxy, or for a host without OAuth.
- The tests below used the cookies method (`--method cookies --browser chromium`). The configs
  above use the extension method, the default, which was not tested with TeamCity.

Tested on 2026-12-02 on Linux (Chromium) and
TeamCity 2026.2.3 with its own login and a user without admin rights: `teamcity_rest_get` for
projects and the build queue, and `teamcity_rest_post` to queue a build.

## When an admin turned the built-in server off

An administrator can turn TeamCity's MCP server off with the `teamcity.ai.mcp.enabled=false`
internal property (see the Configuration table in the README of
[JetBrains' TeamCity MCP plugin](https://github.com/JetBrains/teamcity-mcp#configuration)).
`/app/mcp` then answers `503`, so `ssoxy mcp` fails when the host connects. The property
turns off only `/app/mcp`: TeamCity's REST API stays open to your account, so check that your
organization allows agents to use it.
Daghis' [teamcity-mcp](https://github.com/Daghis/teamcity-mcp), a separate project, runs on your
machine and calls that REST API, which works through `ssoxy run` with your login. Install it once, globally, and add `@2.16.1` to pin the version tested. The [project](https://github.com/Daghis/teamcity-mcp) has
its own install instructions, and [Install the tools ssoxy runs](../install-tools.md) covers the `PATH` your MCP host needs:

```sh
mise use -g node npm:@daghis/teamcity-mcp
```

Then use this configuration:

```json
{
  "mcpServers": {
    "teamcity": {
      "command": "ssoxy",
      "args": [
        "run", "https://teamcity.example.org", "--mcp", "--env", "TEAMCITY_TOKEN={token}",
        "--env", "TEAMCITY_URL={url}", "--env", "MCP_MODE=dev", "--", "teamcity-mcp"
      ]
    }
  }
}
```

- teamcity-mcp sends `TEAMCITY_TOKEN` as `Authorization: Bearer`. That is ssoxy's token, which
  ssoxy removes, so TeamCity sees your session and every tool acts as you.
- `trigger_build` queues a regular build, which shows in the history and can start the builds that
  depend on it.
- The default mode has 35 tools for builds, logs and tests. It still writes: it can cancel and pin
  builds, and `download_build_artifact` and `fetch_build_log` write to any local path the agent
  names, creating its folders and overwriting the file there.
- The full mode's 97 tools can also delete projects and change build settings, agents and VCS
  roots with your rights. teamcity-mcp turns it on for `MCP_MODE=full`, including from a `.env`
  file in the host's working folder, and its `set_mcp_mode` tool lets the agent switch to it. The
  recipe pins the default mode with `MCP_MODE=dev`, which a `.env` can't override, and denying
  `set_mcp_mode` in your MCP host keeps it there.
- The project is no longer maintained (November 2026), and its README points to JetBrains' CLI and
  the built-in server.

Tested on 2026-12-02 on Linux (Chromium), TeamCity
2026.2.3 with the built-in server turned off and a user without admin rights, and teamcity-mcp
2.16.1: `list_projects`, `trigger_build` and `list_queued_builds`, then a logout and a login in the
browser while the server kept running.
