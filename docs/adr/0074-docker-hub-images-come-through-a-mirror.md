# ADR 0074: Docker Hub images come through a mirror

Status: accepted (2026-12-17).

## Context

Docker Hub limits an anonymous client to 100 pulls per 6 hours per IPv4 address or IPv6 /64, and a
free personal account to 200 ([limits](https://docs.docker.com/docker-hub/usage/pulls/)). GitHub's
hosted runners share addresses, and a full CI run here makes 35 to 40 pulls. On 2026-12-16 both runs
of one pull request lost every `e2e-sso` job (4 a run), every `e2e-wayland` job (2) and every `deny`
job (2) to a 429 or 401 from `auth.docker.io` or `registry-1.docker.io`: 16 jobs in all. The `deny`
jobs failed because `cargo-deny-action` builds an image `FROM rust:` from Docker Hub on every run.

## Decision

- `deny` runs cargo-deny from mise, which downloads it from GitHub like the other tools.
- `e2e-sso`, `e2e-wayland` and `e2e-windows-vm` set `registry-mirrors` in the Docker daemon to
  `https://mirror.gcr.io`, Google's cache of Docker Hub. It answers anonymously
  ([docs](https://docs.cloud.google.com/artifact-registry/docs/pull-cached-dockerhub-images)), and the
  daemon pulls from Docker Hub what the mirror lacks. It served all 13 digests the repo pins from
  Docker Hub (checked one by one), and the images keep their names and digests, so nothing else changes.

## Not chosen

- A Docker Hub access token with `docker/login-action`: it needs a secret only the owner can create,
  forks and Dependabot do not get secrets, and 200 pulls per 6 hours is close to what a few CI runs use.
- Another registry for each image: every image would need a copy kept up to date.

## Consequences

- Google says an image is cached with no guarantee, so a pull can still reach Docker Hub and fail
  there. The jobs that failed on 2026-12-16 passed on the pull request's later runs, with
  `docker info` showing the mirror.
- The `e2e-windows-vm` job had not hit the limit; it is set the same way so that it does not.
- If the mirror stops working, the fallback above is the way out.
