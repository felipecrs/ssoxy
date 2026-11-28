# ssoxy

Run a local tool with the session you are already logged in to in your browser.

ssoxy reads the cookies your browser would send to a site, starts a reverse proxy on
`127.0.0.1`, and runs your command against that proxy. Each request the command makes goes
to the real site with your browser session attached, so you need no API token and no
copied cookies.

It was built for MCP servers: tool servers for AI agents that call a web API behind a
browser-only login (Google IAP, Cloudflare Access, Okta, or the app's own login page)
when no API token is available or allowed.

ssoxy gives the command the access you already have in your browser on this machine, and
nothing more. See [SECURITY.md](SECURITY.md).

## Quick start

Install it with [mise](https://mise.jdx.dev):

```sh
mise use -g github:felipecrs/ssoxy
```

Give the site's URL first, then the command after `--`, with the same URL wherever the
command expects it:

```sh
ssoxy run https://ci.example.com -- some-mcp-server --url https://ci.example.com
```

ssoxy replaces that URL in the command's arguments with `http://127.0.0.1:<port>`, the
proxy it just started. When a tool reads its URL from an environment variable, set the
variable with `--env`, and ssoxy replaces the URL there too:

```sh
ssoxy run https://ci.example.com --env SOME_URL=https://ci.example.com -- some-mcp-server
```

If the URL appears in neither place, ssoxy exits before it reads any cookie, because the
command would never reach the proxy. The match is exact: `https://ci.example.com` is
replaced in `https://ci.example.com/api`, and left alone in `https://ci.example.com.evil.net`
and `https://ci.example.com:8443`.

To see which cookies would be sent (names only, never values):

```sh
ssoxy cookies https://ci.example.com
```

## Example: ci.jenkins.io

[ci.jenkins.io](https://ci.jenkins.io) is the Jenkins project's own CI server, and it asks
you to log in, so it is a convenient place to try ssoxy.

1. Log in at <https://ci.jenkins.io> in your browser.
2. Check that ssoxy picks up the session. Jenkins should answer with your user name and
   `"authenticated": true`:

   ```sh
   ssoxy run https://ci.jenkins.io -- curl -s https://ci.jenkins.io/whoAmI/api/json
   ```

3. Add [`mcp-jenkins`](https://github.com/lanbaoshen/mcp-jenkins) to your MCP host. Started
   without a username or password, it sends no credentials of its own, so Jenkins sees only
   your browser session. It also fetches the CSRF crumb for that session by itself.
   `--read-only` keeps it from starting or stopping builds.

   ```json
   {
     "mcpServers": {
       "jenkins": {
         "command": "ssoxy",
         "args": [
           "run", "https://ci.jenkins.io", "--",
           "mise", "x", "pipx:mcp-jenkins", "--",
           "mcp-jenkins", "--jenkins-url", "https://ci.jenkins.io", "--read-only"
         ]
       }
     }
   }
   ```

`mise x` installs the server on first use and runs it, as `npx` or `uvx` would. On Windows
it also avoids a problem: `npx` is a `.cmd` script there, and ssoxy starts commands
directly, which only finds `.exe` files by name.

Jenkins also has an official MCP Server plugin, served at `/mcp-server/mcp`. It exempts a
POST from the CSRF crumb only when the request carries an `Authorization` header, so it
rejects session-cookie clients such as ssoxy. Use a REST API server like `mcp-jenkins`,
which asks Jenkins for the crumb itself.

On Windows, read the notes under [Supported browsers](#supported-browsers) before step 2.

## How it works

```mermaid
sequenceDiagram
    participant Tool as MCP server (child)
    participant Proxy as ssoxy on 127.0.0.1
    participant Store as Browser cookie store
    participant Site as https://ci.example.com

    Proxy->>Store: Read the cookies for the site (once, at start)
    Proxy->>Tool: Start the command with the local URL
    Tool->>Proxy: GET /api/json
    Proxy->>Site: GET /api/json with Cookie, Origin and Referer set for the site
    Site-->>Proxy: 200, maybe with Set-Cookie
    Proxy-->>Tool: 200 (Set-Cookie stays in ssoxy's memory)
    Note over Proxy,Site: The site answers 401, 403 or redirects to a login page
    Proxy->>Store: Read the cookies again, retry once
    Proxy-->>Tool: Still failing: 401, and the login page opens in your browser
```

ssoxy keeps the cookies in memory and reads the browser's store again only after an
authentication failure. Chromium writes cookies to disk lazily, so a session you just
refreshed can take a moment to appear there.

It sets `Host`, `Origin` and `Referer` to the site, because many apps check them on
cookie-authenticated writes, and it turns `Location` headers that point at the site back
into local URLs. Response bodies stream through, so SSE, long polling and streamable HTTP
MCP work.

When the session has expired, ssoxy prints one line to stderr, which most MCP hosts show in
the server's status, and opens the login page once even if several ssoxy processes hit the
same site. It then answers `401` and keeps running, so the next call works once you have
logged in again, with no restart. [ADR 0001](docs/adr/0001-process-model.md) explains why
ssoxy is a wrapper you run per command and not a background service.

The proxy is plain HTTP on a local URL, so a remote HTTP MCP server behind a browser login
can work the same way: point any MCP HTTP client at the local URL.

## Security

ssoxy defends against callers that do not share your access:

- Web pages open in your browser could try to reach the proxy (CSRF, DNS rebinding). ssoxy
  accepts only a loopback `Host` and rejects any request that carries a browser `Origin` or
  `Sec-Fetch-Site` header.
- Other users on the same machine can reach `127.0.0.1` too. With `--token-env VAR`, ssoxy
  gives the command a random secret in `VAR` and accepts only requests that send it as
  `Authorization: Bearer <secret>`. It removes the header before forwarding.
- Cookie values never go to disk, logs or error messages, and the command never sees the
  site's `Set-Cookie` headers.

Reading a browser's cookies and replaying them is also how infostealer malware works. The
difference is who runs it and where the cookies go: here, nowhere off your machine.
[SECURITY.md](SECURITY.md) covers this in full.

## Supported browsers

Chromium-based browsers only. ssoxy reads cookies with
[`rookie-cookies`](https://github.com/teng-lin/rookie-cookies).

| Browser  | Linux | macOS | Windows |
|----------|:-----:|:-----:|:-------:|
| Chrome   | yes   | yes¹  | only closed, `app-bound` build, elevated²³ |
| Edge     | yes   | yes¹  | no³     |
| Brave    | yes   | yes¹  | only closed² |
| Chromium | yes   | yes¹  | only closed² |
| Vivaldi  | yes   | yes¹  | only closed² |

¹ macOS asks for access to the browser's key in the login Keychain on the first run. Choose
Always Allow. Releases are not yet signed with a stable identity, so macOS asks again after
each update (see [SECURITY.md](SECURITY.md#macos-keychain-prompts)).

² On Windows, a running Chromium browser keeps its cookie database locked, so ssoxy can only
read it while that browser is closed. ssoxy stops with an error saying so. Closing the
browser also deletes session-only cookies unless it is set to continue where you left off,
so use the site's "remember me" option if it has one.

³ Chrome 127 and later, and Edge, encrypt cookies on Windows with App-Bound Encryption
("v20"). Decrypting them means impersonating SYSTEM through `lsass.exe`, which endpoint
security products flag, so the default build cannot do it. For Chrome you can opt in: build
with the `app-bound` feature and run ssoxy from an elevated terminal.

```sh
cargo install --locked --git https://github.com/felipecrs/ssoxy --features app-bound
```

`rookie-cookies` holds the App-Bound keys for Google Chrome only, so Edge cookies on Windows
cannot be read even with that build.

When ssoxy finds no session, it stops and lists every profile it checked and what went
wrong with each. Run `ssoxy cookies <url>` to see that list without starting anything.

## Browser extension (experimental)

ssoxy can also ask the running browser for the cookies, through a companion extension in
[`extension/`](extension). That works while the browser runs, on Windows too, with Chrome,
Edge and Brave, and needs no elevated terminal and no decryption.
[ADR 0002](docs/adr/0002-browser-extension.md) explains the trade-offs. The extension is not
in any store yet, so you load it unpacked.

1. Register the native messaging host with your browser (`chrome`, `edge` or `brave`):

   ```sh
   ssoxy install-native-host --browser chrome
   ```

   The registration names the ssoxy binary by its path, so run it again after an upgrade
   that moves the binary.

2. Open `chrome://extensions` (`edge://extensions` in Edge, `brave://extensions` in Brave),
   turn on Developer mode, choose Load unpacked and select the `extension` folder of a ssoxy
   checkout. The extension's ID must be `mgdfnbnppokoknjioeopghebffgomfjk`. After you update
   the checkout, click the extension's reload button on that page: the browser keeps running
   the old code until then.
3. Open the site, click the ssoxy extension icon and allow the site. If the site keeps its
   session cookie on a parent domain, allow that domain (`*.example.com`) too. The popup
   also shows whether ssoxy is connected.
4. Run ssoxy with `--browser extension`:

   ```sh
   ssoxy run https://ci.example.com --browser extension -- some-mcp-server --url https://ci.example.com
   ```

The extension reads cookies only for the sites you allowed. While the browser runs, any
program running as your user can ask ssoxy's local endpoint for those cookies, so allow only
the sites you use with ssoxy. See [SECURITY.md](SECURITY.md#browser-extension-experimental).

One browser profile serves ssoxy at a time. If the extension also runs in another browser or
profile, that one's popup says the endpoint is taken. To undo step 1, run
`ssoxy uninstall-native-host --browser chrome`.

## Exit codes

| Code | Meaning |
|------|---------|
| the command's own code | the command exited on its own |
| `128` + signal number | the command was killed by a signal (Linux and macOS) |
| `70` | ssoxy failed before or while running the command (details on stderr) |

## Install

With mise, from GitHub Releases:

```sh
mise use -g github:felipecrs/ssoxy
```

With Cargo, from source:

```sh
cargo install --locked --git https://github.com/felipecrs/ssoxy
```

## Development

The toolchain and tasks are in `mise.toml`:

```sh
mise run check   # fmt, clippy and tests
mise run build   # release binary
```

The end-to-end tests run the real binary against a fake upstream server and never read a
real browser.

## License

MIT
