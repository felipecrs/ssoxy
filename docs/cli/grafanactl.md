# Grafana CLI

Grafana's [grafanactl](https://github.com/grafana/grafanactl) works through a shim with a Grafana you
log in to through single sign-on: behind an identity-aware proxy such as Google IAP, or with Grafana's
own SSO login. It reads the server from `GRAFANA_SERVER` and sends `GRAFANA_TOKEN` as
`Authorization: Bearer`, so the shim needs only the site:

```sh
ssoxy-cookies shim add grafanactl https://grafana.example.org --browser chrome -- mise x github:grafana/grafanactl -- grafanactl
```

The part from `--` on has mise fetch grafanactl on first use; leave it out when `grafanactl` is
already installed. Use the URL you open Grafana at, including its sub path if it has one
(`https://example.org/grafana`). Then `grafanactl` works as usual, with your Grafana role:

```sh
grafanactl resources get dashboards
```

The variables the shim sets take the place of the server and token of grafanactl's current context
for that command, so you need no context and no service account. Without a context, grafanactl also
needs an org id, so the shim sets `GRAFANA_ORG_ID=1`, the first org of a self-hosted Grafana. For
another org, add `--env GRAFANA_ORG_ID=<id>` to `shim add`.

Tested on 2026-12-02 with grafanactl 0.1.10 on Linux (Chromium) against Grafana 13.3.2, behind a
stand-in for Google IAP and with Grafana's own SSO login under `/grafana`, as an Editor:
`resources get`, `pull --include-managed`, and `push` of a new dashboard, which Grafana logged as
created by that user. Not tried with Grafana Cloud, which takes a stack id instead of an org id.

For a second Grafana, give the shim another name and the flags yourself:

```sh
ssoxy-cookies shim add grafanactl-ops https://ops.example.org/grafana --browser chrome \
  --token-env GRAFANA_TOKEN --env GRAFANA_SERVER=https://ops.example.org/grafana \
  --env GRAFANA_ORG_ID=1 -- grafanactl
```
