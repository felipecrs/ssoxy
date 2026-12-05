---
title: "MCP server recipes"
description: "MCP host configs for servers tested through ssoxy against a running app, and the ones known not to work."
sidebar:
  order: 0
  label: "Overview"
---

MCP host configs for servers tested through ssoxy's cookies method against a running app. The
configs use the extension method, the default, which takes the same arguments but wasn't tested
with these servers; to run them as tested, add `"--method", "cookies", "--browser", "<name>"`:

- [Alertmanager](/recipes/mcp-servers/alertmanager/): alertmanager-mcp-server lists alerts and manages silences.
- [Argo CD](/recipes/mcp-servers/argocd/): argocd-mcp reads and syncs applications, verified in the
  [SSO lab](https://github.com/felipecrs/ssoxy/blob/master/docs/e2e-tests.md#argo-cd).
- [Grafana](/recipes/mcp-servers/grafana/): mcp-grafana searches dashboards, queries datasources and writes
  annotations, verified in the [SSO lab](https://github.com/felipecrs/ssoxy/blob/master/docs/e2e-tests.md#the-sso-lab).
- [Jenkins](/recipes/mcp-servers/jenkins/): mcp-jenkins and Jenkins' MCP Server plugin list jobs and start builds.
- [Prometheus](/recipes/mcp-servers/prometheus/): prometheus-mcp-server runs PromQL queries.
- [SonarQube](/recipes/mcp-servers/sonarqube/): SonarSource's server searches projects and issues and changes an
  issue's status.
- [TeamCity](/recipes/mcp-servers/teamcity/): TeamCity's own MCP server reads through the REST API and queues
  builds, and teamcity-mcp does the same where an admin turned that server off.
- [Vault](/recipes/mcp-servers/vault/): HashiCorp's vault-mcp-server and the `vault` CLI read, write and list secrets
  in a Vault behind IAP, verified in the [SSO lab](https://github.com/felipecrs/ssoxy/blob/master/docs/e2e-tests.md#vault).

To run one of them under MCPProxy, see [Run ssoxy under MCPProxy](/guides/mcpproxy/) for the settings
it needs there.

## Known not to work

- [sapientpants' sonarqube-mcp-server](https://github.com/sapientpants/sonarqube-mcp-server)
  1.10.21 reads, but its writes fail on SonarQube 26.11 with "The 'issue' parameter is missing",
  without ssoxy too. The project is archived; use [SonarSource's server](/recipes/mcp-servers/sonarqube/).
- Atlantis has no MCP server.
