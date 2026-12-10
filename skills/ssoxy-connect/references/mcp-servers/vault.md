# Vault

<!-- Copied from site/src/content/docs/recipes/mcp-servers/vault.md: edit that page, then run `SSOXY_WRITE_SKILLS=1 cargo test -p ssoxy-webtools skills`. -->

HashiCorp's [Vault MCP server](https://github.com/hashicorp/vault-mcp-server) (`vault-mcp-server`)
and the `vault` CLI authenticate to Vault with a Vault token, sent in `X-Vault-Token`. When Vault is
behind an identity-aware proxy such as Google IAP, every request also needs the proxy's session,
which lives in your browser. ssoxy adds that session. You still bring the Vault token, from
`vault login` or the Vault web UI.

ssoxy refuses any request that doesn't carry its per-run token in `Authorization` or
`Proxy-Authorization`, and Vault's clients send neither on their own. They do send the headers in
`VAULT_HEADERS`, a JSON object that Vault's Go client adds to every request, so the configurations
below put ssoxy's token there with `{token}`. Vault's own token stays in `VAULT_TOKEN`: the client refuses keys starting
with `X-Vault-` in `VAULT_HEADERS`, and the CLI and `vault-mcp-server` then fail at startup
([`NewClient`](https://github.com/hashicorp/vault/blob/api/v1.23.0/api/client.go#L673-L695);
`vault-mcp-server` 0.2.0 links api v1.21.0, with the same code).

## Install

HashiCorp publishes `vault-mcp-server` on releases.hashicorp.com, not as GitHub releases, so mise
installs it with its [http backend](https://mise.jdx.dev/dev-tools/backends/http.html). Install it
once, globally; the `@0.2.0` is the version tested. The [project](https://github.com/hashicorp/vault-mcp-server)
has its own install instructions, and [Install the tools ssoxy runs](../install-tools.md) covers the `PATH` your MCP host needs:

```sh
mise use -g "http:vault-mcp-server[url=https://releases.hashicorp.com/vault-mcp-server/{{version}}/vault-mcp-server_{{version}}_{{os(macos='darwin')}}_{{arch(x64='amd64')}}.zip]@0.2.0"
```

## MCP host configuration

Allow the site once, so ssoxy may use your session there: `ssoxy allow add vault.example.com` ([why](https://ssoxy.felipecrs.com/guides/connect-a-tool/)). Then add the server to your MCP host:

```json
{
  "mcpServers": {
    "vault": {
      "command": "ssoxy",
      "args": [
        "run", "https://vault.example.com", "--mcp",
        "--env", "VAULT_ADDR={url}",
        "--env", "VAULT_HEADERS={\"Authorization\":\"Bearer {token}\"}", "--",
        "vault-mcp-server", "stdio"
      ],
      "env": { "VAULT_TOKEN": "<your Vault token>" }
    }
  }
}
```

ssoxy puts its local URL in `VAULT_ADDR` and its per-run token in place of `{token}`. It removes
`Authorization` before forwarding, so Vault gets only your token and the IAP cookie. Add
`"VAULT_NAMESPACE"` to `env` if your Vault uses namespaces.

`vault-mcp-server` reads the token only from `VAULT_TOKEN`, not from `~/.vault-token`. Every one of
its KV tools reads `sys/mounts` first, so the token's policy needs `read` on `sys/mounts`.

## The vault CLI

The `vault` CLI works the same way. Install it with `mise use -g vault`, or as
[HashiCorp describes](https://developer.hashicorp.com/vault/install):

```sh
ssoxy run https://vault.example.com --env 'VAULT_ADDR={url}' --env 'VAULT_HEADERS={"Authorization":"Bearer {token}"}' -- vault kv get secret/app
```

The line runs as it is in sh, bash, zsh, fish and PowerShell 7.3 or later. The single quotes keep
the JSON whole and stop PowerShell from reading `{token}` as a script block. Windows PowerShell 5.1
drops the double quotes inside an argument, so Vault gets broken JSON and fails with `could not
unmarshal environment-supplied headers`: run the line in `pwsh` there. PowerShell 7.3
[changed](https://learn.microsoft.com/powershell/module/microsoft.powershell.core/about/about_preference_variables#psnativecommandargumentpassing)
how it passes arguments to programs.

The CLI reads your token from `VAULT_TOKEN` or from `~/.vault-token`, where `vault login` keeps it. Run
`vault login -method=oidc` through ssoxy the same way to get one: the CLI opens the identity
provider's page in your browser (or, with `skip_browser=true`, prints its URL for you to open), and
the provider sends you back to the CLI on `localhost:8250`. The CLI's calls to Vault go through
ssoxy, with the IAP session.

## A Vault MCP server deployed behind IAP

`vault-mcp-server streamable-http` can also run next to Vault, behind the same IAP. `ssoxy
mcp` connects to it as to any [remote MCP server](https://ssoxy.felipecrs.com/guides/remote-mcp/):

```json
{
  "mcpServers": {
    "vault": {
      "command": "ssoxy",
      "args": ["mcp", "https://vault-mcp.example.com/mcp"]
    }
  }
}
```

The server then calls Vault with the token it was deployed with (its `VAULT_TOKEN`), the same for
everyone who gets past IAP: `ssoxy mcp` can't send a token of your own in `X-Vault-Token`.
Version 0.2.0 also takes the Vault address from a `VAULT_ADDR` request header or a `?VAULT_ADDR=`
query parameter and still falls back to that token
([`VaultContextMiddleware`](https://github.com/hashicorp/vault-mcp-server/blob/v0.2.0/pkg/client/middleware.go)),
so anyone who gets past IAP can point it at a host of their own and receive the shared token. To
stop that, have the proxy in front of the server remove the `VAULT_ADDR` and `VAULT_SKIP_VERIFY`
headers and query parameters, which the server reads the same way, so it always uses the address it
was deployed with.

The server's default `strict` CORS mode refuses requests whose `Origin` it doesn't list. ssoxy's
bridge sends no `Origin`, so the default works.

## What was tested

The scenarios below passed with Vault 2.2.2 (a dev server), `vault-mcp-server` 0.2.0 and the
`vault` CLI 2.2.2, in the [SSO lab](https://github.com/felipecrs/ssoxy/blob/master/docs/e2e-tests.md#vault) with Chromium on Linux, behind
oauth2-proxy standing in for Google IAP. The token's policy reads, writes and lists under
`secret/lab` and nothing under `secret/admin`.

| Scenario | What it does | Result |
|---|---|---|
| `vault` | `vault-mcp-server stdio` through `ssoxy run`: list mounts and secrets, read, write and read back, read a denied path; then log out of IAP in the browser, call again, log in again | works. The denied read returns Vault's `permission denied`, and ssoxy doesn't take it for an expired session. After the logout, the tool returns ssoxy's message to log in (see [When the session ends](#when-the-session-ends)), and the same ssoxy works again under 30 s after the new login |
| `vault-mcp` | the same tools from `vault-mcp-server streamable-http` behind IAP, with its default CORS, through `ssoxy mcp` | works. After the logout, the call fails with ssoxy's message to log in, and works again under 30 s after the new login |
| `vault-cli` | `vault kv get`, `put`, `list` and a denied read through `ssoxy run`; the same read without `VAULT_HEADERS`; `vault login -method=oidc` through ssoxy, against Dex; a read after logging out of IAP | works. Without `VAULT_HEADERS`, the CLI prints ssoxy's refusal. The token from the OIDC login reads the lab's secrets. After the logout, the CLI prints ssoxy's message to log in |

The wait of up to 30 seconds after a new login is Chromium writing the new cookie to disk, as in
the other labs (see [Grafana](https://ssoxy.felipecrs.com/recipes/mcp-servers/grafana/#the-first-30-seconds-after-you-log-in)). It applies only to
the cookies method these scenarios used, not to the extension method.

Without `VAULT_HEADERS`, nothing reaches Vault. The `vault-no-authorization` scenario
recorded this:

| Setup | What the client said |
|---|---|
| ssoxy's token in `VAULT_TOKEN` (`--env VAULT_TOKEN={token}`) | `Code: 403. Errors: * ssoxy: missing or wrong token: send the token ssoxy put in place of {token} in Authorization, …` |
| your Vault token in `VAULT_TOKEN`, ssoxy's token unused | the same, for the CLI and `vault-mcp-server` |
| `--allow-anonymous` | `Code: 401. Raw Message: Unauthorized`: the request goes without cookies, and IAP refuses it |
| ssoxy's token as the password in `VAULT_ADDR` (`http://ssoxy:<token>@127.0.0.1:<port>`) | works, since Go sends it as Basic auth. But Vault's client prints the full URL in every error, token included, so don't use it |

## When the session ends

When the IAP session ends, ssoxy prints that it expired, opens the login page in your browser, and
answers 401 with a JSON error. Vault's client prints the `errors` list of that error, so the model
reads `Code: 401. Errors: * ssoxy: the session for https://vault.example.com expired; log in at …
in your browser, then retry`. Log in again and retry; the MCP server doesn't need a restart.

Through `ssoxy mcp`, the call fails with the same message from ssoxy itself.

A denied path is different: Vault answers `403` with a JSON body, which ssoxy passes on as it is,
so the model reads Vault's `permission denied`.
