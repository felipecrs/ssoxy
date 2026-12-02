# ADR 0012: Shims run a command-line tool through ssoxy under its own name

Status: proposed (2026-12-02)

## Context

`run` wraps one command: `ssoxy-cookies run <site> --browser brave --token-env TEAMCITY_TOKEN --env
TEAMCITY_URL=<site> -- teamcity run list`. That suits an MCP host, which stores the line once. It
does not suit a command-line tool that a person types many times a day, such as JetBrains'
[TeamCity CLI](https://github.com/JetBrains/teamcity-cli): each call needs the site, the method's
flags, and the tool's own variables for its URL and token, which the user has to look up.

The user wants to keep typing `teamcity run list` and have it go through ssoxy.

### How other tools put a command on `PATH` under its own name

| Tool | Unix | Windows | Finds the real program by |
|------|------|---------|---------------------------|
| [mise](https://mise.jdx.dev/dev-tools/shims.html) | symlink to `mise`, which dispatches on `argv[0]` | default `exe`: a copy of the small `mise-shim.exe` as `<tool>.exe`; also `file` (a `.cmd` plus an extensionless script for Git Bash), `hardlink` (same volume as `mise.exe`), `symlink` ("needs administrator rights or Developer Mode") ([`windows_shim_mode`](https://github.com/jdx/mise/blob/HEAD/settings.toml)) | the version the directory's config selects; otherwise "the next executable with the same name on `PATH`" |
| [asdf](https://github.com/asdf-vm/asdf/blob/HEAD/internal/shims/shims.go) | a bash script: `exec asdf exec "<cmd>" "$@"` | not supported | the plugin's install directory |
| [Volta](https://github.com/volta-cli/volta/blob/HEAD/crates/volta-core/src/shim.rs) | symlink to `volta-shim` | a `.cmd` (`volta run %~n0 %*`) plus a bash script for Git Bash, "to create shims without requiring administrator privileges or developer mode" | its own toolchain directory |
| [rustup](https://github.com/rust-lang/rustup/blob/HEAD/src/utils/mod.rs) | symlink to `rustup`, which dispatches on `argv[0]` | symlink, "falling back to hard linking if that fails" (`symlink_or_hardlink_file`) | the selected toolchain |
| [aqua](https://github.com/aquaproj/aqua/blob/HEAD/pkg/installpackage/link.go) | symlink to `aqua-proxy` | hard link to `aqua-proxy.exe` | the version `aqua.yaml` pins |
| [Scoop](https://github.com/ScoopInstaller/Shim) | n/a | a copy of `shim.exe` named after the tool, reading `<name>.shim` beside it for the real path | the path in the `.shim` file |

What this shows:

- A shim is either a copy or link of one dispatcher that reads `argv[0]` (mise, rustup, Volta, aqua),
  or a script that calls the dispatcher with the name (asdf, Volta's `.cmd`).
- On Windows a shim should be an `.exe`. A `.cmd` runs through `cmd.exe`, whose quoting is unsafe for
  arbitrary arguments ([BatBadBut](https://flatt.tech/research/posts/batbadbut-you-cant-securely-execute-commands-on-windows/),
  CVE-2024-24576 in Rust's `Command`), and Node.js refuses to spawn one without a shell since its
  [April 2024 security release](https://nodejs.org/en/blog/vulnerability/april-2024-security-releases-2)
  (CVE-2024-27980). Every Windows shell finds `teamcity.exe` when the user types `teamcity`, since
  `.EXE` is in `PATHEXT`.
- Symlinks on Windows need `SeCreateSymbolicLinkPrivilege` (administrators) or Developer Mode, and
  hard links need the same volume. rustup and mise fall back from one to the other.
- A shim that finds the real program on `PATH` has to skip its own directory, or it runs itself.

### How command-line tools take a server and a token

ssoxy hands the child a random per-run secret in `--token-env`, and the child must send it in
`Authorization`. Whether a tool works through `run` depends on whether it can do that:

| Tool | Server | Credentials | Through `run` |
|------|--------|-------------|---------------|
| [TeamCity CLI](https://github.com/JetBrains/teamcity-cli/blob/HEAD/docs/topics/teamcity-cli-configuration.md) `teamcity` | `TEAMCITY_URL` | `TEAMCITY_TOKEN`, sent as `Authorization: Bearer` (`api/client.go`); `TEAMCITY_HEADER_<NAME>` adds any header | yes |
| [grafanactl](https://github.com/grafana/grafanactl/blob/HEAD/docs/reference/environment-variables/index.md) | `GRAFANA_SERVER` | `GRAFANA_TOKEN`, sent as `Authorization: Bearer` (`internal/server/grafana/requests.go`) | yes |
| [Vault](https://developer.hashicorp.com/vault/docs/commands) `vault` | `VAULT_ADDR`, whose path it keeps (`path.Join(addr.Path, …)` in `api/client.go`) | its own token in `X-Vault-Token`; `VAULT_HEADERS`, a JSON object, adds headers except `X-Vault-*` | yes, once ssoxy can put the secret inside an `--env` value |
| [Argo CD](https://github.com/argoproj/argo-cd/blob/HEAD/docs/user-guide/environment-variables.md) `argocd` | `ARGOCD_SERVER`, host and port without a scheme | `ARGOCD_AUTH_TOKEN`; `-H` adds headers; gRPC, or gRPC-Web with `--grpc-web` | no: ssoxy replaces a URL, and `argocd` takes `host:port` |
| [Jenkins CLI](https://www.jenkins.io/doc/book/managing/cli/) | `JENKINS_URL` | `JENKINS_USER_ID` and `JENKINS_API_TOKEN`, sent as Basic | with `-http` only: its default transport is WebSocket, which ssoxy refuses |
| [GitHub CLI](https://cli.github.com/manual/gh_help_environment) `gh` | `GH_HOST`, a host name it reaches over HTTPS | `GH_ENTERPRISE_TOKEN` | no: it cannot reach the plain-HTTP proxy |
| `kubectl` | the kubeconfig's `server` | the kubeconfig's token or client certificate; no extra headers | no: a cluster accepts no browser session, so the token must reach it |
| `curl` 8.3+ | the URL | `--variable %VAR --expand-header "Authorization: Bearer {{VAR}}"` | yes, with `run` (see the README); a shim for every `curl` call would be wrong |

The TeamCity CLI and grafanactl need nothing new. Vault sends its own token in `X-Vault-Token`, so
its `Authorization` is free, but it can only set that header from `VAULT_HEADERS`, a JSON object that
has to contain the secret. `NOMAD_HTTP_AUTH` and `CONSUL_HTTP_AUTH` (`user:password`, sent as Basic)
have the same shape.

## Decision

### A shim is a named `run`

`shim add` saves the arguments of a `run`, without the command, under a name, and puts a shim with
that name in ssoxy's shim directory. Running the shim runs `run` with those arguments and the real
program, followed by the arguments the shim got:

```sh
ssoxy-cookies shim add teamcity https://teamcity.example.org --browser brave
teamcity run list
# runs: ssoxy-cookies run https://teamcity.example.org --browser brave --token-env TEAMCITY_TOKEN \
#         --env TEAMCITY_URL=https://teamcity.example.org --env TC_INSECURE_SKIP_WARN=1 \
#         --env SSOXY_SHIM=teamcity -- <the real teamcity> run list
```

Every method binary has the same three commands:

- `shim add <name> <site> [run options] [-- <command>...]`. The run options are `run`'s (`--browser`,
  `--token-env`, `--env`, …), checked by the method's own parser when the shim is added. The command
  defaults to `<name>`. Running `shim add` again replaces the shim.
- `shim list`: each shim with its method, site and command, and what stops it from working: the shim
  directory is not on `PATH`, another `<name>` comes first on `PATH`, or a Windows copy is older than
  the binary that made it.
- `shim remove <name>`.

Since a shim is a `run`, anything `run` wraps can be one, including an MCP server, whose host config
then names the shim alone. Logging out, expiry, exit codes and signals behave as for `run`.

### Shipped profiles

For tools whose flags are known, `shim add <name> <site>` fills in `--token-env` and `--env`, unless
the user gives their own `--token-env`. `{site}` stands for the site the user gave:

| Name | Filled in |
|------|-----------|
| `teamcity` | `--token-env TEAMCITY_TOKEN --env TEAMCITY_URL={site} --env TC_INSECURE_SKIP_WARN=1` (the hop to ssoxy is HTTP on loopback, which the CLI would warn about on every command) |
| `grafanactl` | `--token-env GRAFANA_TOKEN --env GRAFANA_SERVER={site}` |
| `vault` | `--token-env SSOXY_TOKEN --env VAULT_ADDR={site} --env VAULT_HEADERS={"Authorization":"Bearer ${SSOXY_TOKEN}"}` |

A tool joins the table once it has been tried against a real server. Other tools take the flags on
the command line, and the saved profile shows exactly what runs.

`run` gains one thing for Vault: in an `--env` value, `${VAR}`, where `VAR` is the `--token-env`
name, becomes the secret. It is replaced only for that name, so no other `$` in a value changes.

### Files

| | Linux | macOS | Windows |
|-|-------|-------|---------|
| Profiles, `shims.json` | `~/.config/ssoxy` | `~/Library/Application Support/ssoxy` | `%LOCALAPPDATA%\ssoxy` |
| Shims | `~/.local/share/ssoxy/shims` | `~/Library/Application Support/ssoxy/shims` | `%LOCALAPPDATA%\ssoxy\shims` |

These are the `dirs` crate's `config_local_dir` and `data_local_dir`, the same split as mise
(configuration in the configuration directory, shims under the data directory), and on Windows both
stay on the machine rather than in the roaming profile, since the shims they describe do.
`SSOXY_HOME` moves both, to `<SSOXY_HOME>/shims.json` and `<SSOXY_HOME>/shims`.

The profiles are JSON: `serde_json` is already in every binary, and `shim add` writes the file. A TOML
parser would be a new dependency in each binary for a file people rarely edit.

```json
{
  "teamcity": {
    "method": "ssoxy-cookies",
    "run": ["https://teamcity.example.org", "--browser", "brave", "--token-env", "TEAMCITY_TOKEN",
            "--env", "TEAMCITY_URL=https://teamcity.example.org", "--env", "TC_INSECURE_SKIP_WARN=1"],
    "command": ["teamcity"]
  }
}
```

The user adds the shim directory to `PATH` ahead of the real tools, as for mise's shims; `shim add`
prints the line for the user's shell, and `shim list` warns when the order is wrong. On Windows the
system `PATH` comes before the user's, so a tool installed for all users (`winget --scope machine`)
wins over a shim in the user's `PATH` and has to be reinstalled per user or moved.

### How a shim is made and what it runs

- The shim is the method binary itself under another name, as with mise, rustup and aqua. At start,
  a binary whose `argv[0]` is not its own name looks the name up in `shims.json`. With no profile of
  that name it carries on as itself, so a renamed binary still works.
- Unix: a symlink. When mise installed the binary, the link goes through mise's `global` or `latest`
  link, as the extension's host registration already does, so it survives mise removing the old
  version after an upgrade.
- Windows: `<name>.exe` as a symlink where Developer Mode or administrator rights allow it, otherwise
  a hard link, otherwise a copy. A hard link or copy keeps the version it was made from; `shim list`
  says so and `shim add <name>` with no site makes it again from the saved profile.
- The real program is the first `<name>` on `PATH` outside the shim directory and not the shim file
  itself, trying `PATHEXT`'s `.com`, `.exe`, `.bat` and `.cmd` on Windows. Rust's `Command` runs a
  `.cmd` safely or refuses the arguments, so a tool installed as an npm script works too, which plain
  `run` cannot find by name.
- A shim passes `SSOXY_SHIM=<name>` to the child, and a shim that starts with its own name there stops
  with an error, so a copy of a shim elsewhere on `PATH` cannot start itself forever.

## Per-invocation cost

Each call of a shimmed tool is a new `run`: read the session, start the proxy, start the tool.

Windows 11, Ryzen 7 5800X, `ssoxy-cookies` 0.4.1 release build started by its real path, Brave
closed, median of 15 (`measure.ps1` below); the machine was busy with other builds, so medians
vary by about 30%:

| Case | Median | Min |
|------|-------:|----:|
| `ssoxy-cookies --version` | 35 ms | 27 ms |
| `run` with a seeded jar (proxy and child, no read) | 83 ms | 72 ms |
| `run` with a real read of Brave's store | 153 ms | 103 ms |
| `cmd /c exit 0` alone | 21–109 ms | 17–37 ms |

Started through mise's own shim instead, `--version` took 414 ms: a shim must point at the real
binary, which the mise-aware link above does on Unix and the Windows `.exe` is by construction.

Linux: TODO.

macOS reads the cookie key from the Keychain on every read. With a stable signing identity, one
Always Allow covers every later read, so the cost is the read itself; without one, macOS asks again
after each update, not after each call (see SECURITY.md, "macOS Keychain prompts").

### ADR 0001 still holds

A tenth of a second per call is below what a person notices next to the tool's own round trip to
the server, so the wrapper-per-command model stays. The cost that matters is elsewhere: on Windows
`ssoxy-cookies` can read only a closed browser, which a person running CLI tools all day rarely has.
There, a shim should use `ssoxy-extension` or `ssoxy-devtools`, which read the running browser.

A long-lived helper, where the first call leaves a proxy running for a few minutes and later calls
reuse it, would save the read but cost:

- the secret on disk, in a file every process of the user can read, where today it lives only in
  the child's environment, and a proxy that answers for minutes after the tool has exited;
- the cookies held in memory between calls, which today end with the call;
- a background process to start detached, time out, find again, replace after an update, and clean
  up after a crash, on three OSes: the lifecycle work ADR 0001 declined.

It is worth revisiting if someone calls a tool through a shim in a tight loop.

## A tool that sends its own `Authorization`

Behind Google IAP, oauth2-proxy or Cloudflare Access, some apps want their own token as well:
`kubectl`, `gh`, or TeamCity with its own access token. Then `Authorization` belongs to the app,
and ssoxy has to recognise its child another way:

| Option | Security | Portability | Cost |
|--------|----------|-------------|------|
| A secret path prefix, `http://127.0.0.1:<port>/<secret>/` | The secret ends up wherever the tool prints its server URL (errors, `--verbose`, a `--web` link opened in the browser); in arguments, other local users can read it | Tools that keep a base path (Vault, TeamCity, Jenkins, `kubectl`), not `gh` or `argocd`; clients that resolve `/api` against the base drop it | Strip the prefix and add it to `Location` |
| The secret in `Proxy-Authorization`, `Authorization` passed on | Same as today: the secret stays in the environment, and the header is hop-by-hop, so ssoxy already drops it before the site | Tools that add headers: TeamCity (`TEAMCITY_HEADER_PROXY_AUTHORIZATION`), Vault (`VAULT_HEADERS`), `argocd -H`, `curl -H`; not `kubectl` or `gh` | A few lines in the token check |
| Check that the TCP peer is a process of the same user (`/proc/net/tcp`, `GetExtendedTcpTable` and the process token, `libproc` on macOS) | Lets in every process of the user, including sandboxed ones that cannot read the browser's store; a descendant-of-ssoxy check is stricter, but parent ids are reused | Every tool | Three unsafe OS-specific implementations, one of which (macOS) cannot be tested here; a table scan per connection |

Recommended: `Proxy-Authorization`. Google IAP takes its own token there when the app already uses
`Authorization` ([Authenticating from Proxy-Authorization header](https://cloud.google.com/iap/docs/authentication-howto#authenticate-proxy-header)),
and the TeamCity CLI's documentation sends it there for IAP. It keeps today's secret and threat model, and only `kubectl` and `gh` stay out. Not built in this
change; see "Left out".

## Left out

- `Proxy-Authorization` for tools that send their own `Authorization`, above.
- A placeholder for the proxy's `host:port`, which `argocd` needs.
- Per-site defaults shared by `run`, `mcp` and shims (say, `--browser` per site). `mcp` already takes
  one line in an MCP host's config, so a shim gains it little.
- Shims for `mcp`.
- A long-lived helper, above.
- Shell scripts or `.cmd` shims, and a separate small launcher binary like `mise-shim.exe`: the method
  binary is the launcher.

## Consequences

- `teamcity`, `grafanactl` and `vault` work under their own names once the shim directory is on
  `PATH`, and other tools with one `shim add` line.
- Every call costs a session read and a proxy start, about a tenth of a second on Windows.
- A binary started under a name other than its own reads `shims.json` once at start.
- On Windows, a shim made as a hard link or copy keeps running the version it was made from until
  `shim add <name>` makes it again.

## Measurement script

<details>
<summary>measure.ps1</summary>

```powershell
param([string]$Exe = (Get-Command ssoxy-cookies).Source, [int]$N = 15)
$env:SSOXY_NOTIFY = 'never'
$state = Join-Path $env:TEMP 'ssoxy-measure-state'
New-Item -ItemType Directory -Force $state | Out-Null
$site = 'https://ssoxy-measure.invalid'
$cases = [ordered]@{
  'child alone (cmd /c exit 0)'       = { cmd /d /c exit 0 }
  'ssoxy --version'                   = { & $Exe --version | Out-Null }
  'run, seeded jar (no browser read)' = { & $Exe run $site --browser brave --token-env T --seed-cookie a=b --no-open --state-dir $state --env "U=$site" -- cmd /d /c exit 0 2>$null }
  'run, real Brave read (no session)' = { & $Exe run $site --browser brave --token-env T --no-open --state-dir $state --env "U=$site" -- cmd /d /c exit 0 2>$null }
  'cookies (read only)'               = { & $Exe cookies $site --browser brave 2>$null | Out-Null }
}
foreach ($name in $cases.Keys) {
  $block = $cases[$name]
  & $block | Out-Null
  $ms = 1..$N | ForEach-Object { (Measure-Command { & $block | Out-Null }).TotalMilliseconds } | Sort-Object
  '{0,-40} median {1,7:N1} ms  min {2,7:N1} ms  (n={3})' -f $name, $ms[[int]($N/2)], $ms[0], $N
}
```

</details>
