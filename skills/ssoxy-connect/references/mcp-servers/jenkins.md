# Jenkins

<!-- Copied from site/src/content/docs/recipes/mcp-servers/jenkins.md: edit that page, then run `SSOXY_WRITE_SKILLS=1 cargo test -p ssoxy-webtools skills`. -->

[mcp-jenkins](https://github.com/lanbaoshen/mcp-jenkins) works through ssoxy with
your Jenkins login, for writes as well as reads: it can list jobs and start builds.

Install it once, globally, and add `@3.6.0` to pin the version tested. The [project](https://github.com/lanbaoshen/mcp-jenkins) has
its own install instructions, and [Install the tools ssoxy runs](../install-tools.md) covers the `PATH` your MCP host needs:

```sh
mise use -g uv pypi:mcp-jenkins
```

mise's Python backend needs uv or pipx, and `uv` in the command installs it.

Allow the site once, so ssoxy may use your session there: `ssoxy allow add jenkins.example.org` ([why](https://ssoxy.felipecrs.com/guides/connect-a-tool/)). Then add the server to your MCP host:

```json
{
  "mcpServers": {
    "jenkins": {
      "command": "ssoxy",
      "args": [
        "run", "https://jenkins.example.org", "--mcp", "--env", "JENKINS_PASSWORD={token}",
        "--env", "JENKINS_URL={url}", "--env", "JENKINS_USERNAME=ssoxy", "--", "mcp-jenkins"
      ]
    }
  }
}
```

- The token goes as the Basic password, so the user name can be anything, and every tool acts
  as you.
- Writes such as `build_item` work because mcp-jenkins gets a CSRF crumb from `/crumbIssuer`
  with your session for each tool call, so they keep working after a Jenkins restart. Should a
  crumb be stale anyway, ssoxy fetches a fresh one and retries (see
  [CSRF tokens](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#csrf-tokens)).
- The tools include `run_groovy_script`, which runs any Groovy script if your account is an
  admin; add `--read-only` to mcp-jenkins' arguments to keep only the tools that read.
- Jenkins forgets every session when it restarts. If your login page has "Keep me signed in",
  tick it: the remember-me cookie survives a restart.

Tested on 2026-12-02 on Linux (Chromium), Jenkins 2.580.3 with its own user
database, and mcp-jenkins 3.6.0: `get_all_items`, `build_item` (also after restarting Jenkins
under a running server) and `get_all_queue_items`. Tested again with mcp-jenkins 3.6.0:
`build_item`, a Jenkins restart, `build_item` and `get_all_queue_items` in one server.

## The MCP Server plugin

Jenkins' own [MCP Server plugin](https://plugins.jenkins.io/mcp-server/) serves MCP at
`/mcp-server/mcp`. ssoxy's [`mcp`](https://ssoxy.felipecrs.com/guides/remote-mcp/) connects an MCP host to
it with your Jenkins login:

```json
{
  "mcpServers": {
    "jenkins": {
      "command": "ssoxy",
      "args": ["mcp", "https://jenkins.example.org/mcp-server/mcp"]
    }
  }
}
```

The plugin exempts a POST from Jenkins' crumb check only when it carries an `Authorization` header
([plugin docs](https://github.com/jenkinsci/mcp-server-plugin#readme)), and ssoxy sends only your
cookies. So ssoxy gets a crumb from `/crumbIssuer/api/json` with your session after the first
refusal, and sends it with every later message (see [CSRF tokens](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#csrf-tokens)).
Jenkins logs one "No valid crumb" warning per session for that first refusal.

Tested on 2026-12-02 on Linux (Chromium), Jenkins
2.580.3 and MCP Server plugin 0.231: `getJobs`, `triggerBuild` and `getBuild`.
