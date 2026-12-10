# SonarQube

<!-- Copied from site/src/content/docs/recipes/mcp-servers/sonarqube.md: edit that page, then run `SSOXY_WRITE_SKILLS=1 cargo test -p ssoxy-webtools skills`. -->

SonarSource's [SonarQube MCP server](https://github.com/SonarSource/sonarqube-mcp-server) works
through ssoxy with your SonarQube login, for writes as well as reads: it can search
projects and issues and change an issue's status.

The server runs as a Docker image, which `docker run --pull=always` fetches at each start, so
there is nothing to install but Docker. See the [project](https://github.com/SonarSource/sonarqube-mcp-server)
for the JAR, which runs without it, and [Install the tools ssoxy runs](../install-tools.md) for the `PATH` your MCP host needs to find `docker`.

Allow the site once, so ssoxy may use your session there: `ssoxy allow add sonarqube.example.org` ([why](https://ssoxy.felipecrs.com/guides/connect-a-tool/)). Then add the server to your MCP host:

```json
{
  "mcpServers": {
    "sonarqube": {
      "command": "ssoxy",
      "args": [
        "run", "https://sonarqube.example.org", "--mcp", "--allow-anonymous",
        "--env", "SONARQUBE_TOKEN={token}", "--env", "SONARQUBE_URL={url}", "--",
        "docker", "run", "--init", "--pull=always", "-i", "--rm", "--network", "host",
        "-e", "SONARQUBE_TOKEN", "-e", "SONARQUBE_URL", "sonarsource/sonarqube-mcp"
      ]
    }
  }
}
```

- The server checks SonarQube's version without the token when it starts, so it needs
  `--allow-anonymous`: ssoxy passes that call on without your session (see
  [Calls without the token](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#calls-without-the-token)). Without the flag it stops
  with "SonarQube answered with ssoxy: missing or wrong token".
- SonarQube refuses a write made with a session unless the `XSRF-TOKEN` cookie is copied into an
  `X-XSRF-TOKEN` header. ssoxy does that for every write.
- `--network host` lets the container reach ssoxy's proxy, which listens on `127.0.0.1`. Docker
  Desktop needs host networking turned on for that (version 4.34 and later, Settings > Resources >
  Network, see [Docker's docs](https://docs.docker.com/engine/network/drivers/host/#docker-desktop)).
  SonarSource also publishes the server as a JAR, which runs without Docker.
- The tools act as you. Add `"-e", "SONARQUBE_READ_ONLY=true"` before the image name to keep only
  the tools that read.

Tested on 2026-12-02 on Linux (Chromium),
SonarQube Community Build 26.11 with its own login, and sonarqube-mcp 1.33.0:
`search_my_sonarqube_projects`, `search_sonar_issues_in_projects` and
`change_sonar_issue_status`.
