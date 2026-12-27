---
title: Verify a release
description: Check that an ssoxy download was built by this repository's release workflow.
sidebar:
  order: 6
---

Each [release](https://github.com/felipecrs/ssoxy/releases) has an archive per platform,
`SHA256SUMS`, and a signed [packslip](https://packslip.dev) manifest, `packslip.sigstore.json`.
Each platform archive also has a
[build provenance attestation](https://docs.github.com/en/actions/concepts/security/artifact-attestations)
that ties it to the workflow run and commit that built it.

Use any one of these. The examples check the Linux x86-64 archive of v0.17.1.

## With the GitHub CLI

```sh
gh attestation verify ssoxy-x86_64-unknown-linux-gnu.tar.gz -R felipecrs/ssoxy \
  --signer-workflow felipecrs/ssoxy/.github/workflows/ci.yaml \
  --source-ref refs/tags/v0.17.1
```

## With the packslip CLI

Download `packslip.sigstore.json` from the same release.

```sh
packslip verify packslip.sigstore.json \
  --pin ps1_5cehwyp2ie72heizvy5yvxdo2i \
  --artifact ssoxy-x86_64-unknown-linux-gnu.tar.gz
```

The pin is this repository's fingerprint. Check that the `ok:` line names
`github.com/felipecrs/ssoxy` and the version you meant.
[mise](https://mise.jdx.dev)'s packslip backend does this check on every install.

## With the release attestation

From v0.17.1, releases are
[immutable](https://docs.github.com/en/code-security/concepts/supply-chain-security/immutable-releases):
their tag and files can't change after publication, and GitHub signs a list of them. This checks
your download against that list:

```sh
gh release verify-asset v0.17.1 ssoxy-x86_64-unknown-linux-gnu.tar.gz -R felipecrs/ssoxy
```

## What these don't cover

`SHA256SUMS` comes from the same release as the archive, so on its own it only catches a damaged
download. The binaries have no Windows Authenticode signature and aren't notarized for macOS
([Release integrity](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#release-integrity)).
