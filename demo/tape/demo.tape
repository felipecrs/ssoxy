# The terminal half of the 75-second demo, recorded headless in a container (see ../compose.tape.yaml):
# an agent asks about a Grafana dashboard behind single sign-on, gets a 401 with no token, one config
# line changes, and the same question is answered. `agent` stands in for the AI agent, so the
# recording is the same every time: it reads an MCP host's config, starts the server it names and
# calls the tools it is given. The container's Chromium is signed in to the lab's Grafana, and
# ssoxy reads its cookie store (the `cookies` method, which needs no desktop browser).
#
# Hide and Show cut the 2 minutes Grafana waits before it rotates a session out of the video: the
# recording needs the lab started with compose.tape.yaml, which sets Grafana's rotation to 2 minutes.
# Wait lines make each step wait for its output instead of for a guessed time.
Output demo.mp4

Set Shell "bash"
Set FontSize 14
Set Width 1440
Set Height 810
Set Padding 24
Set TypingSpeed 45ms
Set Theme "Catppuccin Mocha"

Hide
Type "export PS1='$ ' && cd $(mktemp -d) && cp /tape/mcp.before.json mcp.json && cp /tape/mcp.after.json mcp.ssoxy.json && clear"
Enter
Show

# 1. The agent's config: a Grafana MCP server with no credentials.
Type "cat mcp.json"
Enter
Sleep 3s

# 2. The agent asks about the Orders dashboard. Grafana wants a sign-in, and the server has no token.
Type "agent grafana search_dashboards"
Enter
Wait+Screen@30s /searchUnauthorized/
Sleep 3s

# 3. One line of the config changes: the server runs through ssoxy. The short form, `run grafana`, names
# a site of ssoxy's config file, which entrypoint.sh writes with Grafana's address and the two
# variables; the walkthrough's page gives the same entry with the address spelled out.
Type "diff --color=always mcp.json mcp.ssoxy.json"
Enter
Sleep 4s
Type "cp mcp.ssoxy.json mcp.json"
Enter
Sleep 1s

# 4. The same question.
Type "clear"
Enter
Type `agent grafana search_dashboards get_dashboard_summary='{"uid":"orders"}'`
Enter
Wait+Screen@60s /panelCount/
Sleep 5s

# 5. What ssoxy recorded (one row for the run, which is all `ssoxy log` keeps), and what a server's
# environment holds: a second `ssoxy run`, of `env`, shows a random per-run token and no cookie.
Type `ssoxy log --event run --limit 1 | sed -E '1s/^(AT \(UTC\)) {11}/\1/; 1!s/^[0-9-]{10} //'`
Enter
Wait+Screen@30s /localhost +done/
Sleep 4s
Type "ssoxy run grafana --no-rewrite -- env 2>/dev/null | grep -E 'GRAFANA|cookie'"
Enter
Wait+Screen@30s /GRAFANA_URL=/
Sleep 5s

# 6. Grafana rotates the session every 2 minutes and lets the client do it. The agent keeps its server
# running and asks again after 2 minutes; ssoxy renews the session and the call finishes.
Type "clear"
Enter
Type `agent grafana get_dashboard_summary='{"uid":"orders"}' wait=125 get_dashboard_summary='{"uid":"orders"}'`
Enter
Wait+Screen@60s /panelCount/
Sleep 3s
Hide
Wait+Screen@240s /rotated/
Show
Sleep 6s
