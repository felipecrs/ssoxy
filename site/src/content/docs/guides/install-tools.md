---
title: Install the tools ssoxy runs
description: Install an MCP server or CLI once, globally, so that ssoxy and your MCP host find it by name on Linux, macOS and Windows.
sidebar:
  order: 8
  label: "Install the tools"
---

ssoxy starts the command you give it, by name. Every example on this site calls the tool by its own
name, such as `mcp-grafana` or `teamcity`, and assumes it is installed. You install it once, and
you make sure that the program that starts ssoxy can find it.

## Install it once

[mise](https://mise.jdx.dev) is the suggested way. It installs from GitHub releases, npm and PyPI,
and it pins versions. Each recipe gives its own line:

```sh
mise use -g github:grafana/mcp-grafana
```

- Use `-g`. An MCP host doesn't start servers in your project folders, so a project's `mise.toml`
  doesn't apply.
- To pin a version, add it: `mise use -g github:grafana/mcp-grafana@2.4.0`.
- A Node.js server needs Node.js to run: `mise use -g node npm:argocd-mcp`.
- A Python server needs uv, or pipx: `mise use -g uv pypi:mcp-jenkins`.
- Any other install works as long as the command ends up on the `PATH`: `npm install -g`,
  `uv tool install`, `pipx install`, winget, Scoop, Homebrew, or a downloaded program in a folder
  on the `PATH`. Each recipe links the project's own instructions. Without a `PATH` entry, give the
  full path after `--`.

## Make the host find it

Your terminal and the program that starts ssoxy don't have the same `PATH`. `mise activate` puts
each tool's folder on your terminal's `PATH`. An MCP host, MCPProxy or an editor starts ssoxy
without your shell setup, so it sees only what the system gives every program.

```mermaid
flowchart LR
    T["Terminal<br/>mise activate adds each tool's folder"] --> P["The PATH ssoxy gets"]
    H["MCP host or MCPProxy<br/>no shell setup: system PATH only"] --> P
    S["mise's shims folder<br/>on the system PATH"] --> P
    P --> L["ssoxy looks the tool's name up<br/>.exe, .cmd or .bat on Windows"]
    L --> R["The tool starts"]
```

mise's shims are the fix: one small program per installed tool, all in one folder. Put that folder
on the system `PATH` once, and every tool you install with mise is found, whatever starts ssoxy.

### Windows

Add `%LOCALAPPDATA%\mise\shims` to your user `Path` (Settings, then System, About, Advanced system
settings, Environment Variables). mise's Windows setup asks for this for programs that don't run
PowerShell ([mise: Shims](https://mise.jdx.dev/dev-tools/shims.html)). `mise doctor` prints your
shims folder on its `shims:` line and says `shims_on_path: yes` when it is there already.

A Windows shim runs `mise.exe`, so mise's own folder must be on `Path` too. With it missing, a shim
prints `mise-shim: failed to execute mise: program not found`. mise's PowerShell installer, winget
and Scoop put it there; after a manual install, add its folder yourself
([Installing mise](https://mise.jdx.dev/installing-mise.html#windows)).

Quit the host and start it again: a program reads the `Path` once, when it starts, and a tray app
starts when you sign in.

### macOS and Linux

Where a host's `PATH` comes from depends on the host. MCPProxy runs the command through your login
shell, `$SHELL -l -c`, and mise's docs recommend shims in the login profile for programs that don't
start from your terminal. A login shell reads `~/.zprofile` (zsh), or `~/.bash_profile` or
`~/.profile` (bash), but not `~/.zshrc` or `~/.bashrc`, so a `mise activate` there doesn't reach
it. Put the shims in the login profile, calling mise by its full path, since its folder may not be
on the `PATH` yet (`~/.local/bin/mise` is where its install script puts it, and `command -v mise`
prints yours):

```sh
echo 'eval "$($HOME/.local/bin/mise activate zsh --shims)"' >> ~/.zprofile
```

For bash, write `bash` and use `~/.bash_profile`, or `~/.profile` if that is the file you have.
Then check what a login shell finds, from an environment as empty as a service's:

```sh
env -i HOME="$HOME" "$SHELL" -l -c 'command -v ssoxy mcp-grafana'
```

It should print both paths.

## On Windows, .exe, .cmd and .bat all work

ssoxy looks a bare name up on the `PATH` the command gets, and starts the first `.exe`, `.cmd` or
`.bat` it finds, as a shell does. So `npx`, `npm install -g` tools and mise's shims in any
mode work by name, with no `mise x` and no `cmd /c`. Rust quotes each argument for `cmd.exe`, and
refuses one it can't, such as an argument with a newline. Other `PATHEXT` entries, such as `.ps1`,
need their own interpreter and are not started. See
[ADR 0035](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0035-start-cmd-scripts-by-name.md).

## When ssoxy can't find it

ssoxy says `could not find <name>` with the fix. Then:

1. Run `where <name>` (Windows) or `command -v <name>` in a terminal. No answer means it isn't
   installed: install it as above.
2. If the terminal finds it and the host doesn't, the host's `PATH` lacks the folder: add the shims
   folder as above, then restart the host.
3. For MCPProxy, see [Finding the command](/guides/mcpproxy/#finding-the-command).
