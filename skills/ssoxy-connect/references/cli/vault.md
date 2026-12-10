# Vault CLI

<!-- Copied from site/src/content/docs/recipes/cli/vault.md: edit that page, then run `SSOXY_WRITE_SKILLS=1 cargo test -p ssoxy-webtools skills`. -->

HashiCorp's `vault` CLI works through a shim with a Vault behind an identity-aware proxy such as Google
IAP, where the browser's session gets you past the proxy and Vault's own token does the rest.

Install the CLI once, globally, with `mise use -g vault` (add `@2.2.2` to pin the version tested), or as
[HashiCorp describes](https://developer.hashicorp.com/vault/install). [Install the tools ssoxy runs](../install-tools.md) covers the `PATH`
your shell and MCP host need. Allow the site once, so ssoxy may use your session there: `ssoxy allow add vault.example.org` ([why](https://ssoxy.felipecrs.com/guides/connect-a-tool/)). Then add the shim:

```sh
ssoxy shim add vault https://vault.example.org --env 'VAULT_ADDR={url}' \
  --env 'VAULT_HEADERS={"Authorization":"Bearer {token}"}'
```

On Windows, run it in `pwsh`: Windows PowerShell
5.1 drops the double quotes inside `VAULT_HEADERS`. Then use `vault` with your Vault token as usual,
in `VAULT_TOKEN` or from `vault login`:

```sh
vault kv get secret/team/database
```

Vault sends its own token in `X-Vault-Token` and nothing in `Authorization`, where ssoxy wants its
token. It adds the headers of `VAULT_HEADERS`, a JSON object, to every request, and ssoxy puts its
token where that value says `{token}`. ssoxy removes that header before the request leaves, and Vault
gets your token as it would without ssoxy.

Tested on 2026-12-02 with the vault 2.2.2 CLI on Linux (Chromium) against Vault 2.2.2 behind a
stand-in for Google IAP (oauth2-proxy), with a Vault token: `kv get`, `kv put` and the value read
back, and a read the token's policy denies, which came back as Vault's "permission denied" and not
as an expired session. The same `vault kv get` without the shim got the proxy's 401.
