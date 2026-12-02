# Vault

HashiCorp's [Vault MCP server](https://github.com/hashicorp/vault-mcp-server) (`vault-mcp-server`)
and the `vault` CLI authenticate to Vault with a Vault token, sent in `X-Vault-Token`. When Vault is
behind an identity-aware proxy such as Google IAP, every request also needs the proxy's session,
which lives in your browser. ssoxy adds that session. You still bring the Vault token, from
`vault login` or the Vault web UI.

ssoxy refuses any request that doesn't carry its per-run token in `Authorization`, and Vault's
clients never send that header on their own. They do send the headers in `VAULT_HEADERS`, a JSON
object that Vault's Go client adds to every request
([`NewClient`](https://github.com/hashicorp/vault/blob/api/v1.23.0/api/client.go#L669-L692)). So
the configurations below start the server through a one-line shell that puts ssoxy's token there.

<!-- TODO: drop the shell once ssoxy can write its token into an --env value. -->

## MCP host configuration

Linux and macOS:

```json
{
  "mcpServers": {
    "vault": {
      "command": "ssoxy-cookies",
      "args": [
        "run", "https://vault.example.com", "--browser", "chrome",
        "--token-env", "SSOXY_TOKEN", "--env", "VAULT_ADDR=https://vault.example.com", "--",
        "mise", "x", "http:vault-mcp-server[url=https://releases.hashicorp.com/vault-mcp-server/{{version}}/vault-mcp-server_{{version}}_{{os(macos='darwin')}}_{{arch(x64='amd64')}}.zip]@0.2.0", "--",
        "sh", "-c", "VAULT_HEADERS=$(printf '{\"Authorization\":\"Bearer %s\"}' \"$SSOXY_TOKEN\") exec vault-mcp-server stdio"
      ],
      "env": { "VAULT_TOKEN": "<your Vault token>" }
    }
  }
}
```

Windows:

```json
{
  "mcpServers": {
    "vault": {
      "command": "ssoxy-cookies",
      "args": [
        "run", "https://vault.example.com", "--browser", "chrome",
        "--token-env", "SSOXY_TOKEN", "--env", "VAULT_ADDR=https://vault.example.com", "--",
        "mise", "x", "http:vault-mcp-server[url=https://releases.hashicorp.com/vault-mcp-server/{{version}}/vault-mcp-server_{{version}}_{{os(macos='darwin')}}_{{arch(x64='amd64')}}.zip]@0.2.0", "--",
        "powershell", "-NoProfile", "-Command", "$env:VAULT_HEADERS = ConvertTo-Json -Compress @{ Authorization = 'Bearer ' + $env:SSOXY_TOKEN }; vault-mcp-server stdio"
      ],
      "env": { "VAULT_TOKEN": "<your Vault token>" }
    }
  }
}
```

HashiCorp publishes `vault-mcp-server` on releases.hashicorp.com, not as GitHub releases, so mise
installs it with its [http backend](https://mise.jdx.dev/dev-tools/backends/http.html). ssoxy puts
its local URL in `VAULT_ADDR` and its per-run token in `SSOXY_TOKEN`, and the shell copies the token
into `VAULT_HEADERS`. ssoxy removes `Authorization` before forwarding, so Vault gets only your token
and the IAP cookie. Add `"VAULT_NAMESPACE"` to `env` if your Vault uses namespaces.

`vault-mcp-server` reads the token only from `VAULT_TOKEN`, not from `~/.vault-token`. Every one of
its KV tools reads `sys/mounts` first, so the token's policy needs `read` on `sys/mounts`.

## The vault CLI

The `vault` CLI works the same way:

```sh
ssoxy-cookies run https://vault.example.com --browser chrome \
  --token-env SSOXY_TOKEN --env VAULT_ADDR=https://vault.example.com -- \
  mise x vault -- sh -c 'VAULT_HEADERS=$(printf "{\"Authorization\":\"Bearer %s\"}" "$SSOXY_TOKEN") exec vault kv get secret/app'
```

It reads your token from `VAULT_TOKEN` or from `~/.vault-token`, where `vault login` keeps it. Run
`vault login -method=oidc` through ssoxy the same way to get one: the CLI prints the identity
provider's URL, you open it in your browser, and the provider sends you back to the CLI on
`localhost:8250`. The CLI's calls to Vault go through ssoxy, with the IAP session.

## A Vault MCP server deployed behind IAP

`vault-mcp-server streamable-http` can also run next to Vault, behind the same IAP. `ssoxy-cookies
mcp` connects to it as to any [remote MCP server](../../README.md#remote-mcp-servers):

```json
{
  "mcpServers": {
    "vault": {
      "command": "ssoxy-cookies",
      "args": ["mcp", "https://vault-mcp.example.com/mcp", "--browser", "chrome"]
    }
  }
}
```

The server then calls Vault with the token it was deployed with (its `VAULT_TOKEN`), the same for
everyone who gets past IAP: `ssoxy-cookies mcp` can't send a token of your own in `X-Vault-Token`.

ssoxy's bridge sends the site's origin in an `Origin` header, and the server's default `strict`
CORS mode refuses any origin it doesn't list with `403 Origin not allowed`. Until that changes, the
deployment needs its own origin in `MCP_ALLOWED_ORIGINS`, such as
`MCP_ALLOWED_ORIGINS=https://vault-mcp.example.com`.

<!-- TODO: drop the MCP_ALLOWED_ORIGINS paragraph once https://github.com/felipecrs/ssoxy/pull/42 is merged: its bridge sends no Origin. -->

## What was tested

The scenarios below passed with Vault 2.2.2 (a dev server), `vault-mcp-server` 0.2.0 and the
`vault` CLI 2.2.2, in the [SSO lab](../e2e-tests.md#vault) with Chromium on Linux, behind
oauth2-proxy standing in for Google IAP. The token's policy reads, writes and lists under
`secret/lab` and nothing under `secret/admin`.

| Scenario | What it does | Result |
|---|---|---|
| `vault` | `vault-mcp-server stdio` through `ssoxy-cookies run`: list mounts and secrets, read, write and read back, read a denied path; then log out of IAP in the browser, call again, log in again | works. The denied read returns Vault's `permission denied`, and ssoxy doesn't take it for an expired session. After the logout, see [When the session ends](#when-the-session-ends); the same ssoxy works again about 26 s after the new login |
| `vault-mcp` | the same tools from `vault-mcp-server streamable-http` behind IAP, through `ssoxy-cookies mcp` | works with `MCP_ALLOWED_ORIGINS` set (see above); without it, every call fails with `403 Origin not allowed`. With [PR #42](https://github.com/felipecrs/ssoxy/pull/42)'s build, it works without it. After the logout, the call fails with ssoxy's message to log in, and works again about 27 s after the new login |
| `vault-cli` | `vault kv get`, `put`, `list` and a denied read through `ssoxy-cookies run`, then `vault login -method=oidc` through ssoxy, against Dex | works. The token from the OIDC login reads the lab's secrets |

The 26 to 27 seconds after a new login are Chromium writing the new cookie to disk, as in the other
labs (see [Grafana](grafana.md#the-first-30-seconds-after-you-log-in)).

Without the `VAULT_HEADERS` shell, nothing reaches Vault. The `vault-no-authorization` scenario
recorded this:

| Setup | What the client said |
|---|---|
| ssoxy's token in `VAULT_TOKEN` (`--token-env VAULT_TOKEN`) | `Code: 403. Errors:` (ssoxy's `bad_token`, with its message dropped) |
| your Vault token in `VAULT_TOKEN`, ssoxy's token unused | the same, for the CLI and `vault-mcp-server` |
| `--allow-anonymous` (PR #42's build) | `Code: 401. Raw Message: Unauthorized`: the request goes without cookies, and IAP refuses it |
| ssoxy's token as the password in `VAULT_ADDR` (`http://ssoxy:<token>@127.0.0.1:<port>`) | works, since Go sends it as Basic auth. But Vault's client prints the full URL in every error, token included, so don't use it |

## When the session ends

When the IAP session ends, ssoxy prints that it expired, opens the login page in your browser, and
answers 401 with a JSON error. Vault's client reads only the
`errors` list of an error body, so the model sees just the status, as `Code: 401. Errors:` with
nothing after it. Log in again and retry; the MCP server doesn't need a restart.

Through `ssoxy-cookies mcp`, the model sees ssoxy's own message instead: the call fails with "the
session for https://vault-mcp.example.com expired; log in at … in your browser, then retry".

A denied path is different: Vault answers `403` with a JSON body, which ssoxy passes on as it is,
so the model reads Vault's `permission denied`.
