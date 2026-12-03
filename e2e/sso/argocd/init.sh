#!/bin/sh
# Prepares the lab's Argo CD: its CRDs and settings in the node-less k3s, and a kubeconfig for the
# Argo CD containers. Runs once, in the k3s image (kubectl, sed, busybox), before Argo CD starts.
set -eu

# Renovate bumps this with the image (renovate.json), so the CRDs match the Argo CD that uses them.
version=v3.6.4 # quay.io/argoproj/argocd in compose.argocd.yaml
root=/caddy/caddy/pki/authorities/local/root.crt

# Retries $1 once a second, up to $2 times (120 by default).
wait_for() {
  i=0
  until eval "$1"; do
    i=$((i + 1))
    [ "$i" -le "${2:-120}" ] || { echo "argocd-init: timed out waiting for: $1" >&2; exit 1; }
    sleep 1
  done
}

# k3s writes its kubeconfig for 127.0.0.1; the Argo CD containers reach it by service name.
wait_for '[ -s /kube/k3s.yaml ]'
sed 's#https://127.0.0.1:6443#https://argocd-k3s:6443#' /kube/k3s.yaml >/kube/config
export KUBECONFIG=/kube/config
wait_for 'kubectl get --raw /readyz >/dev/null 2>&1'

# Fetched from GitHub, so retried. kubectl's --request-timeout doesn't cover fetching the file, so
# `timeout` keeps a stalled connection from hanging the job: 3 CRDs, at most 5 tries of 30 s each.
base=https://raw.githubusercontent.com/argoproj/argo-cd/$version/manifests/crds
for crd in application appproject applicationset; do
  wait_for "timeout 30 kubectl apply --server-side -f $base/$crd-crd.yaml >/dev/null" 5
done
kubectl create namespace argocd --dry-run=client -o yaml | kubectl apply -f - >/dev/null

# Argo CD reaches Dex at its public name, through Caddy, so it must trust the lab CA, as a company's
# Argo CD trusts its corporate CA.
wait_for "[ -s $root ]"
ca=$(sed 's/^/        /' "$root")

kubectl apply -f - >/dev/null <<EOF
apiVersion: v1
kind: ConfigMap
metadata:
  name: argocd-cm
  namespace: argocd
  labels: {app.kubernetes.io/name: argocd-cm, app.kubernetes.io/part-of: argocd}
data:
  url: https://argocd.lab.test
  # The same Argo CD behind the IAP stand-in. The lab logs in there only with the local admin, so SSO
  # through this URL is untested.
  additionalUrls: |
    - https://argocd-iap.lab.test
  admin.enabled: "true"
  users.session.duration: ${ARGOCD_SESSION_DURATION:-24h}
  # SSO straight against the lab's Dex, without Argo CD's bundled Dex.
  oidc.config: |
    name: Lab SSO
    issuer: https://dex.lab.test/dex
    clientID: argocd
    clientSecret: lab-argocd-secret
    requestedScopes: [openid, profile, email]
    rootCA: |
$ca
---
apiVersion: v1
kind: ConfigMap
metadata:
  name: argocd-rbac-cm
  namespace: argocd
  labels: {app.kubernetes.io/name: argocd-rbac-cm, app.kubernetes.io/part-of: argocd}
data:
  # Every lab user may read and sync; by default SSO users could do nothing.
  policy.default: role:admin
---
apiVersion: v1
kind: Secret
metadata:
  name: argocd-secret
  namespace: argocd
  labels: {app.kubernetes.io/name: argocd-secret, app.kubernetes.io/part-of: argocd}
stringData:
  # admin / password: the bcrypt hash Dex's config uses for the same password.
  admin.password: \$2a\$10\$2b2cU8CPhOTaGrs1HRQuAueS7JTT5ZHsHSzYiFPm1leZck7Mc8T4W
  admin.passwordMtime: "2026-01-01T00:00:00Z"
EOF

# One application, left for the MCP server to sync. The lab's k3s has no nodes, so its pods stay
# Pending; Argo CD still reports the app, its manifests and its resource tree.
# Its project is created here too, before Argo CD starts, as argocd-server would create it
# (initializeDefaultProject in server/server.go). Left to argocd-server, the controller can reach
# the app before the project exists and mark it InvalidSpecError, which lasts until its next
# resync, 2 to 3 minutes later, and fails any sync before that.
kubectl apply -f - >/dev/null <<EOF
apiVersion: argoproj.io/v1alpha1
kind: AppProject
metadata:
  name: default
  namespace: argocd
spec:
  sourceRepos: ["*"]
  destinations: [{server: "*", namespace: "*"}]
  clusterResourceWhitelist: [{group: "*", kind: "*"}]
---
apiVersion: argoproj.io/v1alpha1
kind: Application
metadata:
  name: guestbook
  namespace: argocd
spec:
  project: default
  source:
    repoURL: https://github.com/argoproj/argocd-example-apps
    # The repository's master on 2026-05-19, so its changes can't break the lab.
    targetRevision: 8088f4c0d970abb09e250248cc97e35623447cb5
    path: guestbook
  destination:
    server: https://kubernetes.default.svc
    namespace: default
EOF
# The lab's kubectl user (tokens.csv) may read what the API holds, through k3s-iap.lab.test.
kubectl create clusterrolebinding lab-kubectl-view --clusterrole=view --user=lab-kubectl \
  --dry-run=client -o yaml | kubectl apply -f - >/dev/null
echo "argocd-init: done"
