# The demo's terminal half, headless: a user's machine (Chromium signed in to the demo's Grafana,
# ssoxy, mcp-grafana) with charmbracelet/vhs on top, which records tape/demo.tape into a video.
# ssoxy itself is mounted in at run time (see compose.yaml).
FROM node:26.15.0-trixie-slim@sha256:d1bc497dd8ceb2b022365a924f667bca16d1cfe64079911ede70f426a8346818 AS modules
WORKDIR /tape
COPY package.json package-lock.json ./
RUN npm ci --omit=dev

FROM ghcr.io/charmbracelet/vhs:v2.0.1@sha256:fa3ee7d3a83ff04336b62cb9071ba81ad6a8ef3f55942d15b3d3cc40252b961c
# Chromium floats with Debian's security updates, as in the SSO lab's client: trixie-security drops
# old versions, so a pin breaks.
RUN apt-get update \
 && apt-get install --yes --no-install-recommends ca-certificates chromium curl socat \
 && rm -rf /var/lib/apt/lists/*
COPY --from=node:26.15.0-trixie-slim@sha256:d1bc497dd8ceb2b022365a924f667bca16d1cfe64079911ede70f426a8346818 /usr/local/bin/node /usr/local/bin/node
# The official Grafana MCP server, from its image (amd64 and arm64).
COPY --from=grafana/mcp-grafana:2.7.0@sha256:e01df3c489fd9efcc93c768b0bcc6db7d4884e2b814bd64a7c61f97f8249d67b /app/mcp-grafana /usr/local/bin/mcp-grafana
WORKDIR /tape
COPY --from=modules /tape/node_modules ./node_modules
COPY package.json agent.mjs login.mjs demo.tape entrypoint.sh mcp.before.json mcp.after.json ./
RUN printf '#!/bin/sh\nexec node /tape/agent.mjs "$@"\n' > /usr/local/bin/agent \
 && chmod +x /usr/local/bin/agent
ENTRYPOINT ["sh", "/tape/entrypoint.sh"]
