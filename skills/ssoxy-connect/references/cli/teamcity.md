# TeamCity CLI

<!-- Copied from site/src/content/docs/recipes/cli/teamcity.md: edit that page, then run `SSOXY_WRITE_SKILLS=1 cargo test -p ssoxy-webtools skills`. -->

JetBrains' [TeamCity CLI](https://github.com/JetBrains/teamcity-cli), `teamcity`, works through a
shim with a TeamCity you log in to in the browser. It reads the server from `TEAMCITY_URL` and sends
`TEAMCITY_TOKEN` as `Authorization: Bearer`.

Install it once, globally (winget, Homebrew and Scoop install it too), and add `@1.9.1` to pin the version tested. The [project](https://github.com/JetBrains/teamcity-cli) has
its own install instructions, and [Install the tools ssoxy runs](../install-tools.md) covers the `PATH` your shell needs:

```sh
mise use -g github:JetBrains/teamcity-cli
```

Allow the site once, so ssoxy may use your session there: `ssoxy allow add teamcity.example.org` ([why](https://ssoxy.felipecrs.com/guides/connect-a-tool/)). Then add the shim:

```sh
ssoxy shim add teamcity https://teamcity.example.org \
  --env 'TEAMCITY_TOKEN={token}' --env TEAMCITY_URL=https://teamcity.example.org \
  --env 'HTTPS_PROXY={proxy}' --env NO_PROXY= --env no_proxy= --env 'SSL_CERT_FILE={ca}' \
  --env GODEBUG=x509sslcertoverrideplatform=1
```

Then `teamcity` works as usual:

```sh
teamcity run list --limit 3
```

The CLI talks to the server's own `https://` URL with ssoxy as its HTTPS proxy, and trusts the CA
ssoxy makes for the run from `SSL_CERT_FILE`. Go reads that variable on Windows and macOS only from
Go 1.27 on; teamcity 1.9.1 is built with Go 1.27 but declares 1.26 in its `go.mod`, so it needs
`GODEBUG=x509sslcertoverrideplatform=1` there
([crypto/x509](https://pkg.go.dev/crypto/x509#SystemCertPool)). On those two systems it then trusts
that CA alone, so its update check and usage analytics can't connect; on Linux the system's roots
stay. `TEAMCITY_TOKEN={token}` takes the place of the token that `teamcity auth login` saved: ssoxy
removes it before the request leaves. Add `--env DO_NOT_TRACK=1` to keep
the CLI from sending usage analytics to JetBrains.

Writes such as `run start` work too: TeamCity wants its CSRF token on a write made with a session,
and ssoxy fetches it after the first refusal.

Tested on 2026-12-02 with teamcity 1.9.1 against TeamCity 2026.2.3 with its own login, as a user
without admin rights: `auth status`, `project list`, `run list`, `api /app/rest/server` and
`run start`. On Linux with Chromium, through `mise x` and through an installed binary; on Windows 11
with the extension method and the session in a headless Chrome, from PowerShell and `cmd.exe`, through
`mise x`.
Those runs used ssoxy's plain-HTTP address. Of the HTTPS form above, only the TLS step through
ssoxy was checked, on 2026-12-05 on Windows 11 and Linux, without a TeamCity session.

## What doesn't work

- `agent term` and `agent exec` use WebSocket, which ssoxy doesn't carry. `run start --local-changes`
  and `server plugin upload` send the server as their `Origin`, which ssoxy's HTTPS proxy takes, but
  they weren't tested.
- Run `teamcity auth login` and `logout` as `SSOXY_SHIM_BYPASS=1 teamcity auth login`: through the
  shim they would run with ssoxy's token and proxy in place of yours. With ssoxy you don't need
  them.
