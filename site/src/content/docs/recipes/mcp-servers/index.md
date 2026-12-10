---
title: "MCP server recipes"
description: "Long notes on the MCP servers tested through ssoxy. The tested tools catalog lists them all, and the ones known not to work."
sidebar:
  order: 0
  label: "Overview"
---

The [tested tools](/tools/?kind=mcp-server) catalog lists every MCP server tried through ssoxy: how
to install it, the host configuration that works, the version and date it was tested, and the ones
known not to work. Search it by app, such as Grafana, Vault or TeamCity.

The pages below this one hold the longer notes for the servers that have them, such as what
Argo CD's session cookie does across a browser restart, or how Grafana rotates its token.
[Argo CD](/recipes/mcp-servers/argocd/), [Grafana](/recipes/mcp-servers/grafana/) and
[Vault](/recipes/mcp-servers/vault/) were verified in the
[SSO lab](https://github.com/felipecrs/ssoxy/blob/master/docs/e2e-tests.md#the-sso-lab).
[Notion](/recipes/mcp-servers/notion/) starts with Notion's own MCP server and CLI, which suit a
member, and adds an unofficial server on your browser's session for a guest, whom Notion's routes
refuse, or for no token. It read and wrote pages through ssoxy on 2026-12-10.

To run one under MCPProxy, see [Run ssoxy under MCPProxy](/guides/mcpproxy/) for the settings it
needs there.
