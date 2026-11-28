# ssoxy

**Run any local tool with your browser's logged-in session.**

`ssoxy` makes "I can use this web service in my browser" imply "my local tools can use
it too". It reads the cookies your browser would send to a target, starts a loopback
reverse proxy, and runs your command pointed at that proxy — which attaches your session
to every request. No API token, no copy-pasting cookies.

The main use case is **MCP servers**: AI-agent tool servers that need to call a web API
behind browser-only SSO (Google IAP, Cloudflare Access, Okta, an app's own login page),
where no API token is available or allowed.

> It grants a local process exactly the access you already have through your own browser,
> on your own machine. It adds no privilege — it automates what you could do by hand. See
> [SECURITY.md](SECURITY.md).

## Quick start

One line in your MCP host's config:

```sh
ssoxy run https://ci.example.com --url-env SOME_TOOL_URL -- some-mcp-server
```

`ssoxy` starts a proxy on `127.0.0.1:<random-port>`, sets `SOME_TOOL_URL` to it, and runs
`some-mcp-server` as a child. The server talks to `http://127.0.0.1:<port>`; `ssoxy`
forwards every request to `https://ci.example.com` with your browser's session attached.

**No env var?** `ssoxy` also rewrites the target URL where it appears in the child's
arguments and inherited environment, so this works too — the `--url` the tool receives is
silently pointed at the local proxy:

```sh
ssoxy run https://ci.example.com -- some-mcp-server --url https://ci.example.com
```

Disable that with `--no-rewrite`. Lock the proxy to the child on a shared machine with
`--token-env VAR` (the child gets a per-run secret it must send as `Authorization:
Bearer`).

Check what cookies would be used (names only, never values):

```sh
ssoxy cookies https://ci.example.com
```

## How it works

```
  some-mcp-server                 ssoxy                      ci.example.com
  (child process)          127.0.0.1:<port>                 (behind SSO)
        │   http  ──request──▶  │                                 │
        │                       │  reads your browser cookies     │
        │                       │  for ci.example.com             │
        │                       │  ──request + Cookie: … ──TLS──▶ │
        │                       │                                 │
        │   ◀──response────────  │  ◀───────── response ────────── │
```

- Cookies are read once at startup into an in-memory jar, and re-read only on an auth
  failure (then the request is retried once — Chromium writes cookies to disk lazily).
- `Host`, `Origin` and `Referer` are rewritten to the target so cookie-authenticated
  writes pass the app's CSRF checks. `Location` headers pointing at the target are
  rewritten back to the local URL. Response bodies stream (SSE / long-poll /
  streamable-HTTP work).
- On session expiry the proxy opens your browser at the login page (deduped across
  several wrappers), prints one line to stderr, and either answers `401` and keeps
  running (`--on-expiry=fail`, default) or exits `75` so the host restarts it
  (`--on-expiry=exit`). See [ADR 0001](docs/adr/0001-process-model.md).

Because it's a plain HTTP reverse proxy on a local URL, the same trick works for **remote
HTTP MCP servers** behind browser SSO: point any MCP HTTP client at the local URL.

## Security model (summary)

`ssoxy` defends against callers that do *not* share your privileges:

- **Web pages in your browser** (CSRF / DNS rebinding): requests must carry a loopback
  `Host`, and any request with a browser `Origin` / `Sec-Fetch-Site` header is rejected.
- **Other OS users**: loopback-only bind plus an optional per-run secret (`--token-env`).
- **Cookie values** are never written to disk, logs, or errors — names only. Upstream
  `Set-Cookie` is captured into the in-memory jar and stripped from the child's view.

Reading and replaying browser cookies is the same mechanism infostealers use; the
difference is who runs it and that nothing ever leaves your machine. Full discussion,
including macOS release-signing requirements, in [SECURITY.md](SECURITY.md).

## Supported browsers

Chromium-family only. Cookie reading uses
[`rookie-cookies`](https://github.com/teng-lin/rookie-cookies).

| Browser  | Linux | macOS | Windows |
|----------|:-----:|:-----:|:-------:|
| Chrome   |  ✅   |  ✅¹  | ⚠️²     |
| Edge     |  ✅   |  ✅¹  | ⚠️²     |
| Brave    |  ✅   |  ✅¹  | ⚠️²     |
| Chromium |  ✅   |  ✅¹  | ⚠️²     |
| Vivaldi  |  ✅   |  ✅¹  | ⚠️²     |

¹ macOS reads the cookie key from the login Keychain in-process; the first run prompts for
access. Sign releases with a stable identity so "Always Allow" survives updates
(see SECURITY.md / ADR 0001).
² Windows Chrome 127+ uses App-Bound Encryption (v20). Decrypting it requires injecting
into a browser process, which endpoint-security tools may flag, so it is **off by default**
and enabled only with `--allow-abe-injection`. Older cookies decrypt without the flag.

## Exit codes

| Code | Meaning |
|------|---------|
| child's code | normal: the child's own exit code is propagated |
| `128+signo` (unix) | the child was terminated by a signal |
| `75` | `--on-expiry=exit`: session expired, restart the wrapper |
| `70` | ssoxy internal error (see stderr) |

## Install

```sh
cargo install ssoxy
```

Prebuilt binaries are on the [GitHub Releases](https://github.com/felipecrs/ssoxy/releases)
page; a Homebrew tap is planned.

## Build from source

Uses [mise](https://mise.jdx.dev):

```sh
mise run check   # fmt + clippy + tests
mise run build   # release binary
```

## License

MIT
