# The user's machine in the SSO lab: Chromium, the MCP servers, and lab.mjs, which drives them.
# ssoxy-cookies itself is mounted in at run time (see ../compose.yaml).
FROM node:24.23.0-trixie-slim@sha256:83079001d4ca6bf276035aa1c7b819b9542fc87a858a4fdc52ccc014bbf92143
# Chromium floats with Debian's security updates: trixie-security drops old versions, so a pin breaks.
RUN apt-get update \
 && apt-get install --yes --no-install-recommends ca-certificates chromium libnss3-tools \
 && rm -rf /var/lib/apt/lists/*
# The official Grafana MCP server, from its image (amd64 and arm64).
COPY --from=grafana/mcp-grafana:2.4.0@sha256:63d4501d3166c2b9242d8a2b5b7df8892c59c6c477be3a2a61bcf8a252671f31 /app/mcp-grafana /usr/local/bin/mcp-grafana
WORKDIR /lab
# lab.mjs's MCP client, and the Argo CD MCP server (argoproj-labs/mcp-for-argocd).
COPY package.json package-lock.json ./
RUN npm ci --omit=dev && npm cache clean --force \
 && ln -s /lab/node_modules/.bin/argocd-mcp /usr/local/bin/argocd-mcp
COPY entrypoint.sh lab.mjs ./
ENTRYPOINT ["sh", "/lab/entrypoint.sh"]
