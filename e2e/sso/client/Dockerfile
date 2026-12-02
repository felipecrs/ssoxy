# The user's machine in the SSO lab: Chromium, the MCP servers, and lab.mjs, which drives them.
# ssoxy-cookies itself is mounted in at run time (see ../compose.yaml).
FROM node:24-trixie-slim@sha256:83079001d4ca6bf276035aa1c7b819b9542fc87a858a4fdc52ccc014bbf92143
RUN apt-get update \
 && apt-get install --yes --no-install-recommends ca-certificates chromium curl libnss3-tools \
 && rm -rf /var/lib/apt/lists/*
# The official Grafana MCP server, from its release.
ARG MCP_GRAFANA_VERSION=2.4.0
ARG MCP_GRAFANA_SHA256=6758ec29de0c300f662a4c74682048e7ab34722515296095928dd0d9c9bfc01f
RUN curl --fail --location --silent --show-error --output /tmp/mcp-grafana.tar.gz \
      "https://github.com/grafana/mcp-grafana/releases/download/v${MCP_GRAFANA_VERSION}/mcp-grafana_Linux_x86_64.tar.gz" \
 && echo "${MCP_GRAFANA_SHA256}  /tmp/mcp-grafana.tar.gz" | sha256sum --check \
 && tar -xzf /tmp/mcp-grafana.tar.gz -C /usr/local/bin mcp-grafana \
 && rm /tmp/mcp-grafana.tar.gz
# The Argo CD MCP server (argoproj-labs/mcp-for-argocd), for compose.argocd.yaml.
RUN npm install --global argocd-mcp@0.9.0 && npm cache clean --force
WORKDIR /lab
COPY package.json package-lock.json ./
RUN npm ci --omit=dev
COPY entrypoint.sh lab.mjs argocd.mjs ./
ENTRYPOINT ["sh", "/lab/entrypoint.sh"]
