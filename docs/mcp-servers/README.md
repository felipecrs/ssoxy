# MCP server recipes

MCP host configs for servers tested through `ssoxy-cookies` against a running app:

- [Alertmanager](alertmanager.md): alertmanager-mcp-server lists alerts and manages silences.
- [Argo CD](argocd.md): argocd-mcp reads and syncs applications, verified in the
  [SSO lab](../e2e-tests.md#argo-cd).
- [Grafana](grafana.md): mcp-grafana searches dashboards, queries datasources and writes
  annotations, verified in the [SSO lab](../e2e-tests.md#the-sso-lab).
- [Jenkins](jenkins.md): mcp-jenkins lists jobs and starts builds.
- [Prometheus](prometheus.md): prometheus-mcp-server runs PromQL queries.
- [Vault](vault.md): HashiCorp's vault-mcp-server and the `vault` CLI read, write and list secrets
  in a Vault behind IAP, verified in the [SSO lab](../e2e-tests.md#vault).

## Known not to work

- SonarSource's [sonarqube-mcp-server](https://github.com/SonarSource/sonarqube-mcp-server)
  1.22 stops at startup: it checks SonarQube's version without the token, and ssoxy rejects
  that call.
- [sapientpants' sonarqube-mcp-server](https://github.com/sapientpants/sonarqube-mcp-server)
  1.10.21 reads, but its writes fail because SonarQube wants its `XSRF-TOKEN` cookie copied
  into an `X-XSRF-TOKEN` header. The project is also archived.
- The endpoint of Jenkins' [MCP Server plugin](https://github.com/jenkinsci/mcp-server-plugin)
  0.231 (`/mcp-server/mcp`): the plugin lets a POST skip the crumb check only when it carries
  an `Authorization` header, which ssoxy removes. Use [mcp-jenkins](jenkins.md) instead.
- Atlantis has no MCP server.
