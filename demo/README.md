# The demo

A Grafana behind single sign-on that runs on your own machine, for anyone to try ssoxy with no
company. The walkthrough is [Try it in 3 minutes](https://ssoxy.felipecrs.com/getting-started/try-it/).
[ADR 0087](../docs/adr/0087-the-demo-lab-is-one-file-on-loopback-http.md) says why it is built this way and what was measured.

```sh
docker compose -f demo/compose.yaml up -d --wait     # Grafana on http://localhost:3000, Dex on 127.0.0.1:5556
docker compose -f demo/compose.yaml down
```

Sign in with `lab@lab.test` and the password `password`. `e2e/sso` is the fuller lab that CI runs, with
TLS, an identity-aware proxy, Argo CD and Vault, and nothing published on the host. This one keeps what a
person's own browser needs to sign in: plain HTTP on `127.0.0.1`, in one file with its configs inline,
which Compose can also read from the repository.

| File | What it is |
|------|------------|
| `compose.yaml` | Dex with one static user, and Grafana with its own SSO login (generic OAuth against Dex), the "Orders" dashboard and a TestData datasource. Both ports are bound to `127.0.0.1`, and every service has a memory and CPU cap |
| `compose.tape.yaml` | The `tape` service, which `tape/` builds and which joins the lab's network, and Grafana's session rotation set to 2 minutes for the recording |
| `tape/` | The terminal half of a demo video, recorded headless |

## The terminal recording

`tape/demo.tape` is a [vhs](https://github.com/charmbracelet/vhs) script for the terminal half of the
75-second demo: an agent asks about a dashboard and gets a 401, one line of its MCP config changes to run
`mcp-grafana` through `ssoxy`, the same question returns the dashboard, `ssoxy log` shows the run and a
second `ssoxy run` shows what a server's environment holds (a random token, no cookie), and, 2 minutes
later, ssoxy renews the session and the call finishes. `ssoxy log` writes one row per run, not one per
call. The recording sets Grafana's rotation interval to its minimum, 2 minutes (`compose.tape.yaml`), and
needs a lab that starts with that file, so take the lab down first. It runs in a container, never on a
desktop:

```sh
SSOXY_BIN=/path/to/a/linux/ssoxy docker compose -f demo/compose.yaml -f demo/compose.tape.yaml run --build --rm tape
```

It writes `demo/out/demo.mp4`. `SSOXY_BIN` is a Linux `ssoxy` for the machine's architecture, such as
the one in a release's `ssoxy-x86_64-unknown-linux-gnu.tar.gz` or `ssoxy-aarch64-unknown-linux-gnu.tar.gz`,
mounted read-only. `docker compose -f demo/compose.yaml down` takes the lab down and needs no
`SSOXY_BIN`.

The config line that changes in the recording is the short form, `ssoxy run grafana --mcp -- mcp-grafana`.
It names a site of ssoxy's config file, which `tape/entrypoint.sh` writes with Grafana's address and the two
variables; the walkthrough's page gives the entry with the address spelled out. The container is a user's machine: Chromium signs in to Grafana through Dex
(`tape/login.mjs`), ssoxy reads its cookie store (the `cookies` method, since the extension method needs a
desktop browser), and `agent` (`tape/agent.mjs`) stands in for the AI agent, with no model, so that every
recording is the same. Hide and Show in the tape cut the 2 minutes Grafana waits before it rotates a
session. Run `run --build --rm tape check` instead to sign in and make one call through ssoxy, and see how long
that takes.
