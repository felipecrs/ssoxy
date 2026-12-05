# MCP server recipes

MCP host configs for servers tested through ssoxy's cookies method against a running app. The
configs use the extension method, the default, which takes the same arguments but wasn't tested
with these servers; to run them as tested, add `"--method", "cookies", "--browser", "<name>"`:

- [Alertmanager](alertmanager.md): alertmanager-mcp-server lists alerts and manages silences.
- [Argo CD](argocd.md): argocd-mcp reads and syncs applications, verified in the
  [SSO lab](../e2e-tests.md#argo-cd).
- [Grafana](grafana.md): mcp-grafana searches dashboards, queries datasources and writes
  annotations, verified in the [SSO lab](../e2e-tests.md#the-sso-lab).
- [Jenkins](jenkins.md): mcp-jenkins and Jenkins' MCP Server plugin list jobs and start builds.
- [Prometheus](prometheus.md): prometheus-mcp-server runs PromQL queries.
- [SonarQube](sonarqube.md): SonarSource's server searches projects and issues and changes an
  issue's status.
- [TeamCity](teamcity.md): TeamCity's own MCP server reads through the REST API and queues
  builds, and teamcity-mcp does the same where an admin turned that server off.
- [Vault](vault.md): HashiCorp's vault-mcp-server and the `vault` CLI read, write and list secrets
  in a Vault behind IAP, verified in the [SSO lab](../e2e-tests.md#vault).

To run one of them under MCPProxy, see [Run ssoxy under MCPProxy](../mcpproxy.md) for the settings
it needs there.

## Known not to work

- [sapientpants' sonarqube-mcp-server](https://github.com/sapientpants/sonarqube-mcp-server)
  1.10.21 reads, but its writes fail on SonarQube 26.11 with "The 'issue' parameter is missing",
  without ssoxy too. The project is archived; use [SonarSource's server](sonarqube.md).
- Atlantis has no MCP server.
