# ADR 0012: Shims run a command-line tool through ssoxy under its own name

Status: accepted (2026-12-02). Amended by ADR 0015 (2026-12-03), which declares shims as config-file sites, and by ADR 0025 (2026-12-05), which made the one `ssoxy` binary every shim's target.

## Context

`run` wraps one command: `ssoxy-cookies run <site> --browser brave --env 'TEAMCITY_TOKEN={token}'
--env 'TEAMCITY_URL={url}' -- teamcity run list`. That suits an MCP host, which stores the line once. It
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

- A shim is a link or copy of a program that reads `argv[0]`, or a script that calls one with the name
  (asdf, Volta's `.cmd`). That program is the tool's main binary only for rustup, and for mise on
  Unix. aqua links its separate `aqua-proxy`, Volta its `volta-shim`, and mise's Windows default
  copies its small `mise-shim.exe`.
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

ssoxy hands the child a random per-run secret where an `--env` value says `{token}`, and its own
address where an argument or `--env` value says `{url}`
([#57](https://github.com/felipecrs/ssoxy/issues/57)). The child must send the secret in
`Authorization`. Whether a tool works through `run` depends on whether it can do that:

| Tool | Server | Credentials | Through `run` |
|------|--------|-------------|---------------|
| [TeamCity CLI](https://github.com/JetBrains/teamcity-cli/blob/HEAD/docs/topics/teamcity-cli-configuration.md) `teamcity` | `TEAMCITY_URL` | `TEAMCITY_TOKEN`, sent as `Authorization: Bearer` (`api/client.go`); `TEAMCITY_HEADER_<NAME>` adds any header | yes |
| [grafanactl](https://github.com/grafana/grafanactl/blob/HEAD/docs/reference/environment-variables/index.md) | `GRAFANA_SERVER` | `GRAFANA_TOKEN`, sent as `Authorization: Bearer` (`internal/server/grafana/requests.go`) | yes |
| [Vault](https://developer.hashicorp.com/vault/docs/commands) `vault` | `VAULT_ADDR`, whose path it keeps (`path.Join(addr.Path, …)` in `api/client.go`) | its own token in `X-Vault-Token`; `VAULT_HEADERS`, a JSON object, adds headers except `X-Vault-*` | yes, with `{token}` inside `VAULT_HEADERS` |
| [Argo CD](https://github.com/argoproj/argo-cd/blob/HEAD/docs/user-guide/environment-variables.md) `argocd` | `ARGOCD_SERVER`, host and port without a scheme | `ARGOCD_AUTH_TOKEN`; `-H` adds headers; gRPC, or gRPC-Web with `--grpc-web` | no: `{url}` is a URL, and `argocd` takes `host:port` |
| [Jenkins CLI](https://www.jenkins.io/doc/book/managing/cli/) | `JENKINS_URL` | `JENKINS_USER_ID` and `JENKINS_API_TOKEN`, sent as Basic | with `-http` only: its default transport is WebSocket, which ssoxy refuses |
| [GitHub CLI](https://cli.github.com/manual/gh_help_environment) `gh` | `GH_HOST`, a host name it reaches over HTTPS | `GH_ENTERPRISE_TOKEN` | no: it cannot reach the plain-HTTP proxy |
| `kubectl` | the kubeconfig's `server` | the kubeconfig's token or client certificate; no extra headers | no: a cluster accepts no browser session, so the token must reach it |
| `curl` 8.3+ | the URL | `--variable %VAR --expand-header "Authorization: Bearer {{VAR}}"` | yes, with `run` (see the README); a shim for every `curl` call would be wrong |

The TeamCity CLI and grafanactl take the secret and the address as whole variables. Vault sends its
own token in `X-Vault-Token`, so its `Authorization` is free, but it can only set that header from
`VAULT_HEADERS`, a JSON object with the secret inside. `NOMAD_HTTP_AUTH` and `CONSUL_HTTP_AUTH` (`user:password`, sent as Basic)
have the same shape.

## Decision

### A shim is a named `run`

A shim is a site of the config file (ADR 0015) with `"shim": true`, and a file with the site's name
in ssoxy's shim directory. Running the shim runs `run` with the site and the real program, followed
by the arguments the shim got:

```sh
ssoxy-extension shim add teamcity https://teamcity.example.org \
  --env 'TEAMCITY_TOKEN={token}' --env TEAMCITY_URL=https://teamcity.example.org \
  --env 'HTTPS_PROXY={proxy}' --env NO_PROXY= --env no_proxy= --env 'SSL_CERT_FILE={ca}' \
  --env GODEBUG=x509sslcertoverrideplatform=1
teamcity run list
# runs: ssoxy-extension run teamcity --quiet --verbatim-args 2 --read-on-request \
#         --env SSOXY_SHIM=teamcity --env PATH=<PATH without the shim directory> \
#         -- <the real teamcity> run list
# and the site adds: https://teamcity.example.org --env 'TEAMCITY_TOKEN={token}' ...
```

Every method binary has the same four commands:

- `shim add <name> [<url> [run options] [-- <command>...]]`. With a URL it writes the site `<name>`
  into the config file: the run options are `run`'s (`--browser`, `--env`, `--login-url`, …),
  checked by the method's own parser when the shim is added, and only those typed are saved as the
  site's keys. Without one it sets `"shim": true` on a site the file has already, if this binary
  runs it. The command defaults to `<name>`; one
  given with a directory, such as `bin/tool`, is saved with its full path, as `~/...` under the
  home directory, or it would name another program in every directory the tool runs from (the
  config file refuses such a path, ADR 0015). With a URL it refuses a site the file has already,
  also one whose name differs only in letter case, which on Windows and macOS is the same shim
  file: `shim add <name>` makes that site a shim, and an edit of the file changes it.
- `shim list`: each shim with its method, site and command, and what stops it from working: the shim
  directory is not on `PATH`, another `<name>` comes first on `PATH`, the binary it runs is gone, a
  Windows copy is older than that binary, the shim file is missing, or a shim file has no site.
- `shim sync`: make the shim of every site that asks for one, pointing each at its method's binary
  (this binary, or where another binary was when it last made a shim here), and remove the shim
  files no site asks for. A shim that runs that binary already stays as it is. This is how the
  shims of a config file from a dotfiles repository appear on a new machine.
- `shim remove <name>`: remove `"shim"` from the site, and the shim file. The site stays.

Since a shim is a `run`, anything `run` wraps can be one, including an MCP server, whose host config
then names the shim alone. Logging out, expiry, exit codes and signals behave as for `run`.

### What the shim changes in the `run`

- The arguments typed after the shim's name reach the tool as typed, as long as they are text: on
  Unix, `run` refuses an argument that is not UTF-8, with or without a shim. `run` replaces `{url}` in the
  command's arguments, which suits a line written for ssoxy, but a person typing a Mustache
  template with `{{url}}` means it literally. So the shim tells `run`, with the hidden
  `--verbatim-args N`, that the last N arguments are the user's, and `run` neither fills those in
  nor refuses a `{token}` among them. Its secret still goes only into `--env` values, never into
  arguments, which other local users can read.
- `--quiet`, unless `SSOXY_QUIET` is set: no line on every call saying that ssoxy read the session
  and how many cookies it sends, and no notice of a CSRF retry or a Grafana token rotation. Errors
  and whatever needs the user (log in, a notification) stay. `SSOXY_QUIET=0` shows the lines again;
  `--quiet` works for `run` too.
- The hidden `--read-on-request`: the session is read on the first request that needs it, not
  before the tool starts, as `ssoxy-capture` does with dialogs on (ADR 0011). A `--help`, a
  `version` or a shell completion that doesn't call the site reads nothing, opens no login page
  and shows no dialog, where a shim started signed out used to show the sign-in dialog at once. A store that can't be read (an
  unknown profile, a locked keychain) no longer stops the call before the tool starts: the request
  gets a 401 that says why.
- `SSOXY_SHIM_BYPASS=1` runs the real program without ssoxy: for a second server, the user's own
  token, a CI machine with the shim directory on `PATH`, or `teamcity auth login`, which through the
  shim would save ssoxy's address as its default server.

### Signing in from a terminal

When a request finds the user signed out, at the first request or when the session expires, ssoxy
opens the login page and its sign-in dialog (ADR 0011). In a terminal, that request now waits for
the dialog to close and then goes again, once: after Continue found the session it works, and the
tool carries on. After Cancel, or ten minutes with no answer, it gets the 401 that says to log in,
as before. Requests that arrive while the dialog is open wait with it.

This is `run`'s behaviour, so it holds for a `run` typed in a terminal as well as for a shim. It
holds only where a person waits for the command:

- ssoxy's standard input and standard error are a terminal. An MCP host talks to its server over
  a pipe, and its call times out before a sign-in with a second factor is done, so under a host the
  401 stays and says to sign in as the dialog asks, as ADR 0011 decided. A tool fed from a pipe
  (`echo … | tool`) gets the 401 too, and so does a shell completion that calls the site: Bash runs
  it with the terminal as input but its standard error in `/dev/null`, where nobody would read why
  the Tab key hangs.
- not `mcp`: the bridge's host is an MCP host, even when someone starts it from a terminal.
- this process's dialog: a request that finds another ssoxy process's dialog for the site open
  gets the 401, since that process reads the session, not this one.
- with dialogs on. Without them (`--ask never`, `CI` set, no desktop) the 401 stays.

A tool's own client may give up first. Vault's waits 60 seconds by default (`VAULT_CLIENT_TIMEOUT`),
and with `ssoxy-cookies` Continue can take another half minute after the sign-in, until the browser
writes the new cookies to disk: 31 seconds for Chromium in the SSO lab. A tool that gives up ends
with its own timeout error, and ssoxy closes the dialog as it exits with it. The login page stays
open, and the next call after the sign-in works.

### Recipes in the docs

ssoxy keeps no table of tools. Each tested tool gets a page under [CLI recipes](https://ssoxy.felipecrs.com/recipes/cli/teamcity/) with one `shim add`
line that was tried against a real server ([TeamCity](https://ssoxy.felipecrs.com/recipes/cli/teamcity/),
[grafanactl](https://ssoxy.felipecrs.com/recipes/cli/grafanactl/), [Vault](https://ssoxy.felipecrs.com/recipes/cli/vault/)), and the site it writes shows exactly
what runs. A built-in table would need `{site}` templating and rules for when the user's own
`--env` wins, and would turn every tool's quirk (grafanactl's `GRAFANA_ORG_ID`, Vault's
`VAULT_HEADERS`) into ssoxy code.

The placeholders keep the recipes free of shells: Vault's line puts `{token}` inside
`VAULT_HEADERS`, and works the same on Windows.

### Files

The sites, shims among them, are in the config file, `~/.config/ssoxy/config.jsonc` on every OS
(ADR 0015). What belongs to the machine stays in its local data directory:

| | Linux | macOS | Windows |
|-|-------|-------|---------|
| Shims | `~/.local/share/ssoxy/shims` | `~/.local/share/ssoxy/shims` | `%LOCALAPPDATA%\ssoxy\shims` |
| `binaries.json`: where each method binary was when it last made a shim | `~/.local/share/ssoxy` | `~/.local/share/ssoxy` | `%LOCALAPPDATA%\ssoxy` |

This is the `dirs` crate's `data_local_dir`, as mise keeps its shims under its data directory, and
on Windows it stays on the machine rather than in the roaming profile. On macOS the shims go to
`~/.local/share`, as mise's do, because a `PATH` entry under `Application Support` has a space to
quote in every shell profile. `SSOXY_HOME` moves both, and the config file, to `<SSOXY_HOME>`.

(2026-12-03: ADR 0015 moved the shims' `run` arguments from `shims.json` to the config file's sites.)

The user adds the shim directory to `PATH` ahead of the real tools, as for mise's shims; `shim add`
prints the line for the user's shell, and `shim list` warns when the order is wrong. On Windows the
system `PATH` comes before the user's, so a tool installed for all users (`winget --scope machine`)
wins over a shim in the user's `PATH`: put the shim directory on the system `PATH` ahead of it, or
install the tool per user.

### How a shim is made and what it runs

- The shim is the method binary itself under another name, as with rustup, and mise on Unix. At
  start, a binary whose `argv[0]` is not its own name looks for a site of that name with `"shim":
  true` in the config file. With none it carries on as itself, so a renamed binary still works,
  unless the shim directory holds a file of that name: then the site is gone, and the call stops and
  says to add it or remove the shim with `shim sync`. On Windows and macOS, whose filesystems ignore
  case by default, `Teamcity` finds the `teamcity` site.
- `binaries.json` records the binary that made the shim (`source`). When mise installed it, that path
  goes through mise's `global` or `latest` link, as the extension's host registration already does,
  so it survives mise removing the old version after an upgrade.
- Unix: the shim is a symlink to `source`.
- Windows: `<name>.exe` as a symlink to `source` where Developer Mode or administrator rights allow
  it, otherwise a hard link, otherwise a copy. A hard link or copy keeps the build it was made from,
  and mise, not ssoxy, does the upgrades, so the shim checks: when its size or modification time
  differs from `source`'s, it starts `source` with the arguments as typed and the shim's name in
  `SSOXY_SHIM_NAME`, and waits for it. `source` makes the run line, so a newer build may change
  `run`'s hidden options, and the old copy never passes a long `PATH` on a command line that Windows
  caps at 32,767 characters. A hard link shares both with its source and `std::fs::copy` keeps them
  (a unit test checks both), so a current shim pays two `stat` calls. `shim list` reports the older
  copy, and `shim sync` makes it again.
- `shim add`, `shim sync` and `shim remove` hold a lock on `config.lock` while they change the
  config file or the shims, and write the file and each shim under a temporary name that they rename
  into place. A call running at the same time never finds either missing or half written, and two of
  them at once keep both changes. Windows can't replace a copy while it runs, nor a hard link
  whose original mise removed (one whose original is still there can be). So `shim add` and
  `shim sync` leave a shim that already runs its `source` alone, and fail on such an older shim
  until its call ends.
- The real program is the first `<name>` on `PATH` outside the shim directory, skipping empty and
  relative entries as Go's `exec.LookPath` does, since they name whatever directory the user is in.
  It also skips a `<name>` that resolves to the shim or to the binary it runs, which is the shim
  directory reached through a link or junction under other names.
  On Windows it tries the extensions in `PATHEXT` that a process can start: `.com`, `.exe`, and
  `.bat` and `.cmd`, which Rust's `Command` runs through `cmd.exe` with safe quoting or refuses.
  Others in `PATHEXT`, such as `.js` or `.ps1`, need their interpreter, so a tool installed as an npm
  script works through its `.cmd`, which plain `run` cannot find by name.
- The child gets `PATH` without the shim directory, as mise does for its own shims. Otherwise a tool
  that runs its own name again finds the shim: mise's shim for a tool with no version set runs "the
  next executable with the same name on `PATH`", and `mise x <tool> -- <tool>` resolves `<tool>` on
  the `PATH` it was given. Both came up with `teamcity` on Linux. Only the entries that end in the
  same two names as the shim directory are resolved, which catches a symlinked home and other
  letter case. An entry that reaches the directory through a link under other names stays, and a
  tool that runs its own name again through it gets the shim back, which runs the real program as
  the next point says.
- A shim passes `SSOXY_SHIM=<name>` to the child. A shim started again with its own name there, by a
  tool that put the shim directory back on `PATH`, runs the real program directly, as Volta does
  with `_VOLTA_TOOL_RECURSION`: the run's environment is already in place. It marks that program
  with `SSOXY_SHIM=!<name>`, and a shim that sees the mark stops with an error, so a copy of the shim
  elsewhere on `PATH` cannot start itself forever.

### Which methods can back a shim

A shim runs once per command, so its method must read the session without asking the user each
time:

| Method | Per call | Shims |
|--------|----------|-------|
| `ssoxy-extension` | a message to the extension in the running browser | yes; the one to use on Windows, and on macOS |
| `ssoxy-cookies` | reads the browser's store | yes where it can: on Windows only while the browser is closed (Chrome also needs elevation for its App-Bound key), on macOS only with Always Allow |
| `ssoxy-devtools --devtools dedicated` | starts the dedicated profile without a window: 0.9 s warm, 1.8 s cold on Windows (ADR 0003) | yes, at that cost per command |
| `ssoxy-devtools --devtools running` | the user clicks Allow on every read (ADR 0003) | refused |
| `ssoxy-browser` | the user clicks Allow once per run (ADR 0004), which is every command | refused |
| `ssoxy-ui`, `ssoxy-capture` | ask for the screen in a dialog (ADR 0011) and take the keyboard on every read (ADRs 0006, 0007) | refused |

Every method binary has the `shim` commands; on the refused ones `shim add` stops with one line
saying why.

## Per-invocation cost

Each call of a shimmed tool is a new `run`: start the proxy, start the tool, and read the session
at the tool's first request.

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
binary, which the mise-aware link above does.

A reviewer's rerun on the same kind of machine while idle (0.4.1, n=21, no browser read): `cmd /c
exit 0` alone 12.7 ms, `--version` 16.2 ms, `run` with a seeded jar 42.4 ms, and `--version`
through mise's shim 294 ms. Without a browser read, ssoxy adds about 30 ms to a call.

Through a shim, on the same machine, the shim a symbolic link, both cases started by name from
PowerShell in turn, n=21, two rounds (`measure-shim.ps1` below):

| Case | Median (round 1, 2) | Min (round 1, 2) |
|------|--------------------:|-----------------:|
| `cmd /c exit 0` alone | 11.4, 12.2 ms | 10.6, 11.0 ms |
| `run` with a seeded jar | 40.2, 40.7 ms | 38.8, 39.3 ms |
| the same `run` through a shim | 40.2, 41.8 ms | 38.8, 39.2 ms |

The shim adds 0 to 1 ms over typing the `run` line.

With `ssoxy-extension`, the method a Windows shim should use: the extension loaded unpacked in
headless Chrome 160 on a throwaway profile, the test suite's fake site as the target, n=21, two
rounds (`measure-ext.ps1` below):

| Case | Median (round 1, 2) | Min (round 1, 2) |
|------|--------------------:|-----------------:|
| `cmd /c exit 0` alone | 12.0, 11.7 ms | 11.5, 11.4 ms |
| `run` with a seeded jar (no read) | 38.1, 38.2 ms | 36.7, 36.2 ms |
| `run` reading the session from the extension | 40.0, 40.3 ms | 38.2, 37.6 ms |
| the same `run` through a shim | 42.8, 42.5 ms | 41.5, 40.9 ms |

Reading the session from the running browser costs about 2 ms, and the shim 2 to 3 ms more, so a
shimmed call with the extension costs about 5 ms more than a `run` with no read. These shims still
read before the tool started; since they read at the first request, a call like `cmd /c exit 0`
that sends none skips the read.

Linux: WSL2 (kernel 6.18) on the same machine, release build, seeded jar, child `true`, n=15
(`measure-linux.sh` below). `true` alone took 3.4 ms and `ssoxy-cookies --version` 5.2 ms.

| Case | Median | Min |
|------|-------:|----:|
| `run` with a seeded jar | 25.1 ms | 24.0 ms |
| the same `run` through a shim | 25.1 ms | 23.5 ms |

The shim's own work is reading its list of shims (now the config file) and finding the real
program on `PATH` without its own directory. Resolving every `PATH` entry to recognise that
directory cost 228 ms (min) here: WSL's `PATH` had 67 entries, 50 of them Windows directories under
`/mnt/c`, each component a round trip to the Windows file server. Resolving only entries named
`shims` still caught mise's Windows shim directory, at 32 ms. Resolving only entries that end in the
same two names as the shim directory (`ssoxy/shims`) costs nothing measurable, and still finds it
under another spelling, such as a symlinked home or other letter case.

macOS: not measured. There `ssoxy-cookies` reads the cookie key from the Keychain through
`/usr/bin/security` on every read, and Allow covers one read: without Always Allow, every call of a
shimmed tool that reaches the site asks for the login password. Always Allow stops the prompts,
but lets any process running as the user read the key (see SECURITY.md, "macOS Keychain prompts").

### ADR 0001 still holds

A tenth of a second per call is below what a person notices next to the tool's own round trip to
the server, so the wrapper-per-command model stays. The cost that matters is elsewhere: on Windows
`ssoxy-cookies` can read only a closed browser, which a person running CLI tools all day rarely has,
and on macOS it prompts as above. There, shims use `ssoxy-extension`, which reads the running
browser in a few milliseconds.

A long-lived helper, where the first call leaves a proxy running for a few minutes and later calls
reuse it, would save the read but cost:

- the secret on disk, in a file every process of the user can read, where today it lives only in
  the child's environment, and a proxy that answers for minutes after the tool has exited;
- the cookies held in memory between calls, which today end with the call;
- a background process to start detached, time out, find again, replace after an update, and clean
  up after a crash, on three OSes: the lifecycle work ADR 0001 declined.

It is worth revisiting if someone calls a tool through a shim in a tight loop.

## Left out

- `Proxy-Authorization` for tools that send their own `Authorization` behind an identity-aware proxy
  (`kubectl`, `gh`, TeamCity with its own access token); Google IAP takes its token there. A
  follow-up now that the CSRF work in `proxy/mod.rs` has merged. (2026-12-03: ADR 0013 takes ssoxy's
  token there and adds `{proxy}`; `kubectl` and `gh` still can't, since they send their token only
  over HTTPS.)
- A placeholder for the proxy's `host:port`, which `argocd` needs.
- Per-site defaults shared by `run`, `mcp` and shims (say, `--browser` per site). `mcp` already takes
  one line in an MCP host's config, so a shim gains it little. (2026-12-03: ADR 0015's sites are
  these.)
- Shims for `mcp`.
- A long-lived helper, above.
- Shell scripts or `.cmd` shims, and a separate small launcher binary like `mise-shim.exe`: the method
  binary is the launcher.

## Consequences

- `teamcity`, `grafanactl` and `vault` work under their own names once the shim directory is on
  `PATH`, each with the one `shim add` line its page gives, and other tools the same way.
- Every call that reaches the site costs a session read and a proxy start, about a tenth of a second
  on Windows. A call that sends no request reads nothing.
- In a terminal, a call made while signed out waits for the user to sign in and then works, instead
  of failing with a 401.
- A binary started under a name other than its own reads the config file once at start.
- On Windows, a shim made as a hard link or copy starts the binary it was made from when an upgrade
  changed it, which costs a second process start until `shim sync`.

## Measurement scripts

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
  'run, seeded jar (no browser read)' = { & $Exe run $site --browser brave --env 'T={token}' --seed-cookie a=b --no-open --state-dir $state --env "U=$site" -- cmd /d /c exit 0 2>$null }
  'run, real Brave read (no session)' = { & $Exe run $site --browser brave --env 'T={token}' --no-open --state-dir $state --env "U=$site" -- cmd /d /c exit 0 2>$null }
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

<details>
<summary>measure-shim.ps1</summary>

```powershell
param([Parameter(Mandatory)][string]$Exe, [int]$N = 31)
# What a shim costs over typing the `run` it stands for, on Windows: the same `run`, typed and through
# a shim, taken in turn so load hits both alike, each started by name as a user types it. Seeded jar,
# so no browser read. Median and min of N.
$env:SSOXY_NOTIFY = 'never'
$oldPath = $env:Path
$tmp = Join-Path $env:TEMP "ssoxy-measure-shim-$PID"
$env:SSOXY_HOME = Join-Path $tmp 'ssoxy'
$env:SSOXY_STATE_DIR = Join-Path $tmp 'state'
New-Item -ItemType Directory -Force $env:SSOXY_STATE_DIR | Out-Null
$bin = Join-Path $tmp 'bin'
New-Item -ItemType Directory -Force $bin | Out-Null
Copy-Item $Exe (Join-Path $bin 'ssoxy-cookies.exe')
$env:Path = $bin + ';' + $env:Path
$site = 'https://ssoxy-measure.invalid'
$opts = @($site, '--browser', 'brave', '--env', 'T={token}', '--seed-cookie', 'a=b', '--no-open', '--env', 'U={url}')
$cmd = (Get-Command cmd.exe).Source
ssoxy-cookies shim add mycmd @opts -- $cmd /d /c exit 0 2>&1 | Out-Null
$env:Path = (Join-Path $env:SSOXY_HOME 'shims') + ';' + $env:Path
$cases = [ordered]@{
  'cmd /c exit 0 alone'         = { & $cmd /d /c exit 0 }
  'run, seeded jar'             = { ssoxy-cookies run @opts -- $cmd /d /c exit 0 2>$null }
  'the same run through a shim' = { mycmd 2>$null }
}
$ms = @{}
foreach ($k in $cases.Keys) { $ms[$k] = [Collections.Generic.List[double]]::new(); & $cases[$k] | Out-Null }
for ($i = 0; $i -lt $N; $i++) {
  foreach ($k in $cases.Keys) { $ms[$k].Add((Measure-Command { & $cases[$k] | Out-Null }).TotalMilliseconds) }
}
foreach ($k in $cases.Keys) {
  $s = $ms[$k] | Sort-Object
  '{0,-30} median {1,7:N1} ms  min {2,7:N1} ms  (n={3})' -f $k, $s[[int]($N / 2)], $s[0], $N
}
"PATH entries: $(($env:Path -split ';').Count); the shim is a $((Get-Item (Join-Path $env:SSOXY_HOME 'shims\mycmd.exe')).LinkType)"
$env:Path = $oldPath
Remove-Item -Recurse -Force $tmp
```

</details>

<details>
<summary>measure-ext.ps1</summary>

Needs the extension installed as the README says and the browser running, and a `Target` site
whose session the browser has. The numbers above came from a throwaway headless Chrome with the
extension loaded through CDP's `Extensions.loadUnpacked` and a cookie set for the fake site.

```powershell
param([Parameter(Mandatory)][string]$Exe, [Parameter(Mandatory)][string]$Target, [int]$N = 21)
# What a call costs with ssoxy-extension on Windows: a `run` that reads the session from the extension
# in a running browser, the same `run` through a shim, and a `run` with a seeded jar (no read), taken
# in turn so load hits all alike, each started by name.
$env:SSOXY_NOTIFY = 'never'
$oldPath = $env:Path
$tmp = Join-Path $env:TEMP "ssoxy-measure-ext-$PID"
$env:SSOXY_HOME = Join-Path $tmp 'ssoxy'
$env:SSOXY_STATE_DIR = Join-Path $tmp 'state'
New-Item -ItemType Directory -Force $env:SSOXY_STATE_DIR | Out-Null
$env:Path = (Split-Path $Exe) + ';' + $env:Path
$opts = @($Target, '--env', 'T={token}', '--no-open', '--quiet', '--env', 'U={url}')
$cmd = (Get-Command cmd.exe).Source
ssoxy-extension shim add mycmd @opts -- $cmd /d /c exit 0 2>&1 | Out-Null
$env:Path = (Join-Path $env:SSOXY_HOME 'shims') + ';' + $env:Path
$cases = [ordered]@{
  'cmd /c exit 0 alone'              = { & $cmd /d /c exit 0 }
  'run, seeded jar (no read)'        = { ssoxy-extension run @opts --seed-cookie a=b -- $cmd /d /c exit 0 2>$null }
  'run, read from the extension'     = { ssoxy-extension run @opts -- $cmd /d /c exit 0 2>$null }
  'the same run through a shim'      = { mycmd 2>$null }
}
$ms = @{}
foreach ($k in $cases.Keys) {
  $ms[$k] = [Collections.Generic.List[double]]::new()
  & $cases[$k] | Out-Null
  if ($LASTEXITCODE -ne 0) { "warm-up of '$k' exited $LASTEXITCODE" }
}
for ($i = 0; $i -lt $N; $i++) {
  foreach ($k in $cases.Keys) { $ms[$k].Add((Measure-Command { & $cases[$k] | Out-Null }).TotalMilliseconds) }
}
foreach ($k in $cases.Keys) {
  $s = $ms[$k] | Sort-Object
  '{0,-32} median {1,7:N1} ms  min {2,7:N1} ms  (n={3})' -f $k, $s[[int]($N / 2)], $s[0], $N
}
"the shim is a $((Get-Item (Join-Path $env:SSOXY_HOME 'shims\mycmd.exe')).LinkType)"
$env:Path = $oldPath
Remove-Item -Recurse -Force $tmp
```

</details>

<details>
<summary>measure-linux.sh</summary>

```sh
#!/bin/bash
# Per-invocation cost of wrapping one command with ssoxy-cookies on Linux, and of doing it through a
# shim. Prints the median and min of N runs. Usage: measure-linux.sh <ssoxy-cookies> [N]
BIN=$1; N=${2:-15}
export SSOXY_NOTIFY=never
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
export SSOXY_HOME=$tmp/ssoxy SSOXY_STATE_DIR=$tmp/state
site=https://ssoxy-measure.invalid
opts=("$site" --browser chromium --env 'T={token}' --seed-cookie a=b --no-open --env 'U={url}')
"$BIN" shim add mytrue "${opts[@]}" -- true 2>/dev/null || { echo "shim add failed"; exit 1; }
export PATH=$SSOXY_HOME/shims:$PATH

measure() {
  local name=$1; shift
  "$@" >/dev/null 2>&1 # warm up
  local ms=()
  for _ in $(seq "$N"); do
    local t0=$(date +%s%N); "$@" >/dev/null 2>&1; local t1=$(date +%s%N)
    ms+=($(( (t1 - t0) / 10000 )))
  done
  local sorted=($(printf '%s\n' "${ms[@]}" | sort -n))
  local med=${sorted[$((N / 2))]} min=${sorted[0]}
  printf '%-36s median %4d.%02d ms  min %4d.%02d ms  (n=%d)\n' "$name" $((med / 100)) $((med % 100)) $((min / 100)) $((min % 100)) "$N"
}

measure 'child alone (true)' true
measure 'ssoxy --version' "$BIN" --version
measure 'run, seeded jar' "$BIN" run "${opts[@]}" -- true
measure 'the same run through a shim' mytrue
uname -r; nproc; grep -m1 'model name' /proc/cpuinfo
```

</details>
