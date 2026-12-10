# Grafana CLI

<!-- Copied from site/src/content/docs/recipes/cli/grafanactl.md: edit that page, then run `SSOXY_WRITE_SKILLS=1 cargo test -p ssoxy-webtools skills`. -->

Grafana's [grafanactl](https://github.com/grafana/grafanactl) works through a shim with a Grafana you
log in to through single sign-on: behind an identity-aware proxy such as Google IAP, or with Grafana's
own SSO login. It reads the server from `GRAFANA_SERVER` and sends `GRAFANA_TOKEN` as
`Authorization: Bearer`.

Install it once, globally, and add `@0.1.10` to pin the version tested. The [project](https://github.com/grafana/grafanactl) has
its own install instructions, and [Install the tools ssoxy runs](../install-tools.md) covers the `PATH` your shell needs:

```sh
mise use -g github:grafana/grafanactl
```

Allow the site once, so ssoxy may use your session there: `ssoxy allow add grafana.example.org` ([why](https://ssoxy.felipecrs.com/guides/connect-a-tool/)). Then add the shim:

```sh
ssoxy shim add grafanactl https://grafana.example.org \
  --env 'GRAFANA_TOKEN={token}' --env 'GRAFANA_SERVER={url}' \
  --env GRAFANA_ORG_ID=1
```

`{url}` is ssoxy's local address without a path, so for a Grafana under a sub
path, give the site with it and add the path to the variable: `https://example.org/grafana` and
`GRAFANA_SERVER={url}/grafana`. Then `grafanactl` works as usual, with your Grafana role:

```sh
grafanactl resources get dashboards
```

The variables take the place of the server and token of grafanactl's current context for that
command, so you need no context and no service account. Without a context, grafanactl stops with
"failed to find path ( $.contexts.default.grafana )" unless it also gets an org id, hence
`GRAFANA_ORG_ID=1`, the first org of a self-hosted Grafana. For a second Grafana, add another shim
under another name, such as `grafanactl-ops`, with `-- grafanactl` at the end, so that the shim runs the
real tool.

Tested on 2026-12-02 with grafanactl 0.1.10 on Linux (Chromium) against Grafana 13.3.2, behind a
stand-in for Google IAP and with Grafana's own SSO login under `/grafana`, as an Editor:
`resources get`, `pull --include-managed`, and `push` of a new dashboard, which Grafana logged as
created by that user. Not tried with Grafana Cloud, which takes a stack id instead of an org id.
