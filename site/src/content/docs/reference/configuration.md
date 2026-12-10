---
title: Configuration file
description: Name your sites once in config.jsonc and use the name where the URL went. Every key, and ssoxy's environment variables.
sidebar:
  order: 2
---

Name your sites once in `~/.config/ssoxy/config.jsonc`, the same path on every OS
(`%USERPROFILE%\.config\ssoxy\config.jsonc` on Windows), and use the name where the URL went:

```jsonc
{
  "$schema": "https://raw.githubusercontent.com/felipecrs/ssoxy/master/schema/config.schema.json",
  // Defaults for every site.
  "method": "cookies",
  "browser": "brave",
  "sites": {
    // ssoxy mcp app, in an MCP host's config
    "app": {
      "url": "https://app.example.org/mcp",
      "login-url": "https://app.example.org"
    },
    // the teamcity shim, and ssoxy run teamcity -- teamcity run list, which runs the real
    // teamcity: its shim steps aside inside a run of its own site
    "teamcity": {
      "url": "https://teamcity.example.org",
      "method": "extension",
      "env": {"TEAMCITY_TOKEN": "{token}", "TEAMCITY_URL": "https://teamcity.example.org",
              "HTTPS_PROXY": "{proxy}", "NO_PROXY": "", "no_proxy": "", "SSL_CERT_FILE": "{ca}",
              "GODEBUG": "x509sslcertoverrideplatform=1"},
      "shim": true
    }
  }
}
```

## Keys

- A site's keys are the flags of the same name: `login-url` is `--login-url`, `env` holds one
  `--env` per variable, and `profile` or `port` go to the commands that take them. `run`, `mcp`,
  `request` and `cookies` take a site's name in place of its URL, and so does a shim. A site can't
  be named `config`: `ssoxy mcp config` is [its own command](/guides/mcp-host-config/).
- `port` is the proxy's port for `run`. For `mcp` it makes `ssoxy mcp <site>` serve over HTTP on
  that port, as [`--port`](/guides/remote-mcp/#over-http-ssoxy-mcp-port) does.
- `env` takes the placeholders `--env` takes: `{token}`, `{url}`, `{proxy}` and `{ca}`. Keep a
  tool's own token out of the file, which may end up in a public repository; the tool still reads it
  from its config or your environment.
- `method` is `--method`: how ssoxy reads the site's session. Some keys are for one method only:
  `profile` for `cookies`, and `attach`, `launch` and the other capture flags for `capture`. A site
  that has one its method doesn't take is an error; one at the top of the file applies only to the
  sites whose method takes it. The same goes for a `browser` the extension doesn't run in, such as
  `firefox`, at the top of the file.
- `command` is what `run <site>` runs when no `--` follows, by default the site's name. Its program
  is a name on `PATH`, a full path, or a path under `~/`. ssoxy refuses another relative path, which
  would run a different program in each directory you call it from.
- `webtools` holds `ssoxy web`'s settings: see
  [Which browser loads the pages](/web-tools/browsers/).

The [JSON schema](https://github.com/felipecrs/ssoxy/blob/master/schema/config.schema.json) lists
every key with its description.

## Precedence

A flag you type wins over the file, and so do `SSOXY_ASK`, `SSOXY_NOTIFY` and `SSOXY_QUIET`. A
variable you set with `--env` replaces the site's of that name. A site's own value wins over the
defaults at the top: `method`, `browser`, `ask`, `notify` and `quiet`.

## Format

It is JSON with comments and trailing commas. Editors check it against the schema `$schema` names.
ssoxy stops at a wrong value and says where, and skips a key it doesn't know with a warning (a quiet
shim keeps it to itself): on another machine, a newer ssoxy may have added it.

## In your dotfiles

The file can be a link into your dotfiles repository. ssoxy writes it only for `shim add` and
`shim remove`, changes only the member they add or remove, keeps your comments and layout, and
writes through the link. A link to nothing, such as a repository you haven't cloned yet, stops ssoxy
with an error instead of passing for an empty file. Nothing in it is tied to one machine;
`shim sync` makes the shims on a new one.

On Windows a symbolic link needs Developer Mode. Without it, link the folder with a junction
(`mklink /J %USERPROFILE%\.config\ssoxy <repository>\ssoxy`) or set `SSOXY_CONFIG` to the file in
your repository.

## Where it is

`XDG_CONFIG_HOME` moves it to `$XDG_CONFIG_HOME/ssoxy/config.jsonc`, `SSOXY_HOME` to
`$SSOXY_HOME/config.jsonc`, and `SSOXY_CONFIG` names another file. `SSOXY_CONFIG` and `SSOXY_HOME`
must be full paths.

See [ADR 0015](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0015-config-file.md).

## The data folder

Everything else ssoxy writes is in one folder, `ssoxy` in the OS's local data folder
(`%LOCALAPPDATA%\ssoxy` on Windows, `~/.local/share/ssoxy` on Linux and macOS), or `SSOXY_HOME`:

| In the folder | What it is |
|---------------|------------|
| `extension/` | The extension that `ssoxy setup --unpacked` writes for you to load in the browser |
| `hosts/` | The browsers' native messaging host manifests, on Windows, where the registry points at them |
| `shims/`, `binaries.json` | The [shims](/guides/cli-shims/) and the ssoxy each runs |
| `state/` | Which login pages ssoxy opened lately, the screen lock of the `capture` method, and the tokens `ssoxy mcp --port` gave a host |
| `webtools/` | What `ssoxy web actions` remembers: the actions it ran, and what it showed you as new |
| `config.lock` | Held while a command changes the config file or the shims |

Move it, and the browser still points at the old unpacked extension: run `ssoxy setup --browser
<browser> --unpacked` again and load the new folder. `ssoxy uninstall` removes the registration
and the extension's files, so delete the folder by hand to remove the rest. To see everything a command would
write before it does, pass it `--dry-run`: `setup`, `uninstall` and `shim sync` take it.

## Environment variables

| Variable | What it does |
|----------|--------------|
| `SSOXY_CONFIG` | The config file to read, as a full path. |
| `SSOXY_HOME` | A full path to a folder for all of ssoxy's own files: `config.jsonc` (unless `SSOXY_CONFIG` names one) and the [data folder's](#the-data-folder) files. By default those are in `ssoxy` in the OS's local data folder (`~/.local/share` on macOS). |
| `XDG_CONFIG_HOME` | Moves the config file to `$XDG_CONFIG_HOME/ssoxy/config.jsonc`. |
| `SSOXY_ASK` | `--ask`: `never` (or `off`, `false`, `0`) turns [dialogs](/reference/dialogs-and-notifications/#dialogs) off. |
| `SSOXY_NOTIFY` | `--notify`: `never` (or `off`, `false`, `0`) turns [notifications](/reference/dialogs-and-notifications/#notifications) off. |
| `SSOXY_QUIET` | `0` makes a shim say when it reads your session and how many cookies it sends. |
| `SSOXY_BROWSER_PATH` | The browser's executable, for a browser installed where ssoxy doesn't look. |
| `SSOXY_SHOW_CHALLENGES` | Same as `ssoxy web --show-challenges`: bring a captcha or sign-in page in your own browser to the front, and wait for you to answer it. |
| `SSOXY_SHIM_BYPASS` | `1` runs a shimmed tool without ssoxy. |
| `SSOXY_WEBTOOLS_DUMP` | A folder where `ssoxy web` writes each refused page, for debugging ([When a site says no](/web-tools/errors/)). |
| `CI` | When set, dialogs and notifications are off unless `--ask always` or `--notify always`. |
