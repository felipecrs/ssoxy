# TeamCity CLI

JetBrains' [TeamCity CLI](https://github.com/JetBrains/teamcity-cli), `teamcity`, works through a
shim with a TeamCity you log in to in the browser. It reads the server from `TEAMCITY_URL` and sends
`TEAMCITY_TOKEN` as `Authorization: Bearer`:

```sh
ssoxy-cookies shim add teamcity https://teamcity.example.org --browser chrome \
  --env 'TEAMCITY_TOKEN={token}' --env 'TEAMCITY_URL={url}' \
  --env TC_INSECURE_SKIP_WARN=1 -- mise x github:JetBrains/teamcity-cli -- teamcity
```

The part from `--` on has mise fetch the CLI on first use; leave it out when `teamcity` is already
installed (winget, Homebrew, Scoop, `mise use -g github:JetBrains/teamcity-cli`), which also saves
mise's start on every command (about 0.1 s on Linux). On Windows, where `ssoxy-cookies` reads only a
closed browser, use `ssoxy-extension shim add` with the same options except `--browser`. Then
`teamcity` works as usual:

```sh
teamcity run list --limit 3
```

For that command, ssoxy's local address and token take the place of the server and token that
`teamcity auth login` saved. `TC_INSECURE_SKIP_WARN=1` stops the CLI from warning on every command
that the hop to ssoxy is plain HTTP, which stays on your machine. Add `--env DO_NOT_TRACK=1` to keep
the CLI from sending usage analytics to JetBrains.

Writes such as `run start` work too: TeamCity wants its CSRF token on a write made with a session,
and ssoxy fetches it after the first refusal.

Tested on 2026-12-02 with teamcity 1.9.1 against TeamCity 2026.2.3 with its own login, as a user
without admin rights: `auth status`, `project list`, `run list`, `api /app/rest/server` and
`run start`. On Linux with Chromium, through `mise x` and through an installed binary; on Windows 11
from PowerShell and `cmd.exe`, through `mise x`, with the session cookie handed to ssoxy directly
since the browsers were open.

## What doesn't work

- `run start --local-changes`, `server plugin upload`, and `agent term` and `agent exec` send an
  `Origin` header, which ssoxy refuses as a browser's request. `agent term` and `agent exec` also use
  WebSocket, which ssoxy doesn't carry.
- Links the CLI builds itself (`--web`, and the edit links of `job step` and `project vcs`) point at
  ssoxy's local address, which is gone once the command ends.
- Run `teamcity auth login` and `logout` as `SSOXY_SHIM_BYPASS=1 teamcity auth login`: through the
  shim they would save ssoxy's local address in `~/.config/tc/config.yml`. With ssoxy you don't need
  them.
