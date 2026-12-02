#!/bin/sh
# Sets up the lab's Vault as a team would: a policy for agents, a token with it for the MCP server and
# the CLI, OIDC against Dex for people, and secrets to read. Runs once, in the Vault image, with the
# dev server's root token.
set -eu

root=/caddy/caddy/pki/authorities/local/root.crt

# Retries $1 once a second, up to 120 times.
wait_for() {
  i=0
  until eval "$1"; do
    i=$((i + 1))
    [ "$i" -le 120 ] || { echo "vault-init: timed out waiting for: $1" >&2; exit 1; }
    sleep 1
  done
}

wait_for 'vault status >/dev/null 2>&1'

# What an agent may do: read, write and list under secret/lab, and list the mounts, which every tool
# of the Vault MCP server reads first. Nothing under secret/admin.
vault policy write lab - >/dev/null <<'EOF'
path "sys/mounts" {
  capabilities = ["read"]
}
path "secret/data/lab/*" {
  capabilities = ["create", "read", "update", "delete"]
}
path "secret/metadata/lab/*" {
  capabilities = ["read", "list", "delete"]
}
EOF

vault kv put secret/lab/database username=app password=lab-db-password >/dev/null
vault kv put secret/lab/api key=lab-api-key >/dev/null
vault kv put secret/admin/root password=lab-admin-password >/dev/null

# `vault login -method=oidc` against Dex, with the lab policy. Vault reaches Dex at its public name,
# through Caddy, so it trusts the lab CA, as a company's Vault trusts its corporate CA.
wait_for "[ -s $root ]"
# Each `docker compose run` of the lab runs this again, on the same Vault.
vault auth list | grep -q '^oidc/' || vault auth enable oidc >/dev/null
wait_for "vault write auth/oidc/config >/dev/null \
  oidc_discovery_url=https://dex.lab.test/dex \
  oidc_discovery_ca_pem=@$root \
  oidc_client_id=vault oidc_client_secret=lab-vault-secret default_role=lab"
vault write auth/oidc/role/lab >/dev/null \
  user_claim=email oidc_scopes=email,profile token_policies=lab token_ttl=1h \
  allowed_redirect_uris=https://vault.lab.test/ui/vault/auth/oidc/oidc/callback \
  allowed_redirect_uris=http://localhost:8250/oidc/callback

# The token a user would put in the MCP server's VAULT_TOKEN, with a fixed ID so the lab knows it.
# Last, so the lab's client takes a working token as the sign that Vault is ready.
vault token lookup lab-agent-token >/dev/null 2>&1 ||
  vault token create -id=lab-agent-token -policy=lab -orphan -ttl=24h -display-name=lab-agent >/dev/null
echo "vault-init: done"
