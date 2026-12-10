---
title: Shims for CLIs
description: Keep typing a CLI's own name, such as teamcity, and have it run through ssoxy with your browser session.
sidebar:
  order: 4
---

For a command-line tool you type yourself, a shim saves you the `run` line: it is a command of the
tool's own name that runs the tool through ssoxy, so you keep typing `teamcity run list`.

```sh
ssoxy shim add teamcity https://teamcity.example.org \
  --env 'TEAMCITY_TOKEN={token}' --env TEAMCITY_URL=https://teamcity.example.org \
  --env 'HTTPS_PROXY={proxy}' --env NO_PROXY= --env no_proxy= --env 'SSL_CERT_FILE={ca}' \
  --env GODEBUG=x509sslcertoverrideplatform=1
```

`shim add` takes the arguments of a `run`, without the command, and saves the ones you type as a new
site `teamcity` in your [config file](/reference/configuration/), with `"shim": true`. A `browser` at
the top of the file stays there. For a site the file has already, `shim add teamcity` alone makes it
a shim, and you change the site by editing the file.

It puts a `teamcity` that starts ssoxy in ssoxy's shim directory. Add that directory to `PATH` ahead
of the real tool, once: `shim add` prints the line for your shell. From then on, `teamcity run list`
runs that `run` with the real `teamcity`, found further down `PATH`, and passes what you type after
`teamcity` as you typed it. The real tool must be installed, as
[Install the tools ssoxy runs](/guides/install-tools/) says. After `--`, give the command when it
is not the name, such as `-- teamcity-cli`.

## When a shim reads your session

The shim's site has to be in your [`allow` list](/reference/configuration/#allowed-sites) first
(`ssoxy allow add teamcity.example.org`, once); a call to a shimmed tool for a site outside it fails
with `site_not_allowed` before ssoxy reads a cookie.

Every call of a shimmed tool reads your session again at its first request, so a call that sends
none, such as `teamcity --help`, reads nothing and shows no dialog. When you are signed out, a call
in a terminal waits while ssoxy's [dialog](/reference/dialogs-and-notifications/#dialogs) guides
you, then carries on, unless the tool gives up first (Vault after 60 seconds).

The method must read your session without asking you: the extension method, or the cookies method
where it can read the browser's store (always with Firefox; with a Chromium-based browser, on
Windows only while it is closed and on macOS only with Always Allow, see
[Supported browsers](/reference/browsers/)). The capture method takes the keyboard on every run, so
it can't back a shim.

## Manage shims

- `shim list` shows what each shim runs and what stops it from working, and `shim remove <name>`
  removes one (the site stays).
- `shim sync` makes the shims the config file asks for and removes the others: run it on a new
  machine whose config file came with your dotfiles, or after moving ssoxy. `shim sync --dry-run`
  lists what it would link and remove, and changes nothing.
- `SSOXY_SHIM_BYPASS=1 teamcity ...` runs the real tool without ssoxy, for another server or your
  own token.
- A shim prints only errors and what needs you; `SSOXY_QUIET=0` shows when it reads your session
  and how many cookies it sends.

Tested lines: [TeamCity](/recipes/cli/teamcity/), [Grafana](/recipes/cli/grafanactl/) and
[Vault](/recipes/cli/vault/). See
[ADR 0012](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0012-cli-shims.md).
