#!/bin/sh
# Makes this container a user's machine for the demo, then records the tape.
#
# The lab's Grafana and Dex are at http://localhost:3000 and http://127.0.0.1:5556 on a user's
# machine, so socat forwards those two ports of this container's loopback to the lab's services:
# the sign-in, ssoxy and the config then use the same addresses as the walkthrough's.
#
# With no arguments it records tape/demo.tape into /out. `check` runs mcp-grafana through ssoxy once
# and says how long that took. Any other command runs as it is, on the machine this sets up.
set -eu

socat TCP-LISTEN:3000,bind=127.0.0.1,fork,reuseaddr TCP:grafana:3000 2>/dev/null &
socat TCP-LISTEN:5556,bind=127.0.0.1,fork,reuseaddr TCP:dex:5556 2>/dev/null &

until curl -fs http://localhost:3000/api/health >/dev/null; do sleep 1; done

# What a user's browser holds once they have signed in to Grafana, in the profile ssoxy's cookies
# method reads. The extension method (ssoxy's default) needs a desktop browser, so the tape reads
# the cookie store instead; the config file below says so, and nothing else differs.
node /tape/login.mjs http://localhost:3000

mkdir -p "$HOME/.config/ssoxy"
cat > "$HOME/.config/ssoxy/config.jsonc" <<'EOF'
{
  "method": "cookies",
  "browser": "chromium",
  "sites": {
    "grafana": {
      "url": "http://localhost:3000",
      "env": { "GRAFANA_SERVICE_ACCOUNT_TOKEN": "{token}", "GRAFANA_URL": "{url}" }
    }
  }
}
EOF
ssoxy allow add localhost >/dev/null

case "${1:-record}" in
  record)
    cd /out
    exec vhs /tape/demo.tape
    ;;
  check)
    # One call through ssoxy, timed: what the walkthrough's last step costs once signed in.
    cd "$(mktemp -d)"
    printf '%s\n' '{ "mcpServers": { "grafana": { "command": "ssoxy", "args": ["run", "grafana", "--mcp", "--", "mcp-grafana"] } } }' > mcp.json
    start=$(date +%s%3N)
    agent grafana search_dashboards='{"query":"Orders"}'
    echo "first answer through ssoxy: $(( $(date +%s%3N) - start )) ms"
    ;;
  *)
    exec "$@"
    ;;
esac
