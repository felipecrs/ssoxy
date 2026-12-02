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
for that command, so you need no context and no service account.

VERIFIED

For a second Grafana, give the shim another name and the flags yourself:

```sh
ssoxy-cookies shim add grafanactl-ops https://ops.example.org/grafana --browser chrome \
  --token-env GRAFANA_TOKEN --env GRAFANA_SERVER=https://ops.example.org/grafana -- grafanactl
```
