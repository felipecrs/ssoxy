# The user's machine in the SSO lab: Chromium, the MCP servers, and lab.mjs, which drives them.
# ssoxy-cookies itself is mounted in at run time (see ../compose.yaml).
FROM node:26.14.0-trixie-slim@sha256:0266f6c9d930c7e62881a56f737231ea23fc02b0e96703da0784a09032f71389 AS lab
# Chromium floats with Debian's security updates: trixie-security drops old versions, so a pin breaks.
RUN apt-get update \
 && apt-get install --yes --no-install-recommends ca-certificates chromium libnss3-tools \
 && rm -rf /var/lib/apt/lists/*
# The official Grafana MCP server, from its image (amd64 and arm64).
COPY --from=grafana/mcp-grafana:2.5.0@sha256:fcdba8b0cbab05b26699f4d22747d44616da3e5258fb4d8a47342d73fdd95ebd /app/mcp-grafana /usr/local/bin/mcp-grafana
WORKDIR /lab
# lab.mjs's MCP client, and the Argo CD MCP server (argoproj-labs/mcp-for-argocd).
COPY package.json package-lock.json ./
RUN npm ci --omit=dev && npm cache clean --force \
 && ln -s /lab/node_modules/.bin/argocd-mcp /usr/local/bin/argocd-mcp
COPY entrypoint.sh lab.mjs ./
ENTRYPOINT ["sh", "/lab/entrypoint.sh"]

# Vault's lab (../compose.vault.yaml) adds the vault CLI and the official Vault MCP server. The CLI is
# 550 MB, so the other labs build without it.
FROM lab AS vault
COPY --from=hashicorp/vault:2.2.2@sha256:dfa48c2fa2b0099ccb47681ec5c4804bf5aec9d6879ecfee07ad4b92a5427ad6 /bin/vault /usr/local/bin/vault
COPY --from=hashicorp/vault-mcp-server:0.2.0@sha256:e4e8df2fb7d27f12c5cb8d1c5b37663a9569ad5ce0047fa0281c56a1769222aa /bin/vault-mcp-server /usr/local/bin/vault-mcp-server

# Argo CD's lab (../compose.argocd.yaml) adds kubectl, for its k3s behind the IAP stand-in: the k3s
# binary the lab runs already, which is kubectl when called by that name.
FROM lab AS argocd
COPY --from=rancher/k3s:v1.37.3-k3s1@sha256:80bfd663457d6bab8f12c97a6023bd681ceca2a3e9de8279e995665a33a2b956 /bin/k3s /usr/local/bin/kubectl
