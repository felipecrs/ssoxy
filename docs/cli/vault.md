# Vault CLI

HashiCorp's `vault` CLI works through a shim with a Vault behind an identity-aware proxy such as Google
IAP, where the browser's session gets you past the proxy and Vault's own token does the rest:

```sh
ssoxy-cookies shim add vault https://vault.example.org --browser chrome -- mise x vault -- vault
```

The part from `--` on has mise fetch the CLI on first use; leave it out when `vault` is already
installed. Then use `vault` with your Vault token as usual, in `VAULT_TOKEN` or from `vault login`:

```sh
vault kv get secret/team/database
```

Vault sends its own token in `X-Vault-Token` and nothing in `Authorization`, where ssoxy wants its
token. It adds the headers of `VAULT_HEADERS`, a JSON object, to every request, so the shim sets
`VAULT_ADDR` to ssoxy's local address and
`VAULT_HEADERS={"Authorization":"Bearer ${SSOXY_TOKEN}"}`, with ssoxy's token in `SSOXY_TOKEN`. ssoxy
removes that header before the request leaves, and Vault gets your token as it would without ssoxy.

VERIFIED
