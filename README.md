# ssoxy

Run a local tool with the session you are already logged in to in your browser.

ssoxy reads the cookies your browser would send to a site, starts a reverse proxy on
`127.0.0.1`, and runs your command against that proxy. Each request the command makes goes
to the real site with your browser session attached, so you need no API token and no
copied cookies.

It was built for MCP servers: tool servers for AI agents that call a web API behind a
browser login, such as single sign-on in front of an internal app or the app's own login
page, when no API token is available or allowed.

ssoxy gives the command the access you already have in your browser on this machine, and
nothing more. See [SECURITY.md](SECURITY.md).

## Quick start

Install it with [mise](https://mise.jdx.dev):

```sh
mise use -g github:felipecrs/ssoxy
```

Name the site, the browser to read, and an environment variable for the token, then give
the command after `--`, with the site's URL wherever the command expects it:

```sh
ssoxy run https://app.example.org --browser chrome --token-env APP_TOKEN -- some-mcp-server --url https://app.example.org
```

When it starts, ssoxy:

1. reads the cookies Chrome would send to `https://app.example.org`, and prints which profile
   it used and the cookie names (never values);
2. starts a proxy on `http://127.0.0.1:<port>` and replaces the site's URL in the command's
   arguments with it;
3. puts a random token in `APP_TOKEN` and starts the command.

The command has to send that token on every request, the way it would send an API token:
as `Authorization: Bearer <token>`, as `Authorization: <scheme> <token>` with another
scheme, or as the password of `Authorization: Basic`. ssoxy rejects requests without it and
removes the header before forwarding, so the site sees only your cookies and other programs
on your machine cannot use the proxy.

When a tool reads its URL, user name or token from environment variables, set them with
`--env`. ssoxy replaces the site's URL in those values too:

```sh
ssoxy run https://app.example.org --browser chrome --token-env APP_TOKEN --env APP_URL=https://app.example.org -- some-mcp-server
```

ssoxy stops before it starts the command, with an error that says what to do, when:

- the site's URL appears in neither the command's arguments nor an `--env` value, so the
  command would never reach the proxy. The match is exact: `https://app.example.org` is
  replaced in `https://app.example.org/api`, and left alone in
  `https://app.example.org.evil.net` and `https://app.example.org:8443`;
- the browser has no cookies for the site, its cookie store cannot be read, or more than one
  of its profiles has cookies for the site (choose one with `--profile`). The error lists
  every profile it checked.

To see which cookies would be sent, names only:

```sh
ssoxy cookies https://app.example.org --browser chrome
```

## Try it with Wikipedia

Wikipedia's API accepts the session cookie of a logged-in user, and anyone can create an
account, so it is a quick way to check that ssoxy works.

1. Log in at <https://en.wikipedia.org> in your browser. On Windows, quit the browser
   afterwards (see [Supported browsers](#supported-browsers)).
2. Ask the API who you are. curl 8.3 or later can read the token from the environment:

   ```sh
   ssoxy run https://en.wikipedia.org --browser brave --token-env TOKEN -- curl -s --variable %TOKEN --expand-user "ssoxy:{{TOKEN}}" "https://en.wikipedia.org/w/api.php?action=query&meta=userinfo&format=json"
   ```

   The answer has your user name. If it says `"anon"`, the browser had cookies for
   Wikipedia but no logged-in session.

## Use it from an MCP host

Put ssoxy in front of the server's command in the host's configuration:

```json
{
  "mcpServers": {
    "app": {
      "command": "ssoxy",
      "args": [
        "run", "https://app.example.org", "--browser", "chrome", "--token-env", "APP_TOKEN", "--",
        "mise", "x", "npm:some-mcp-server", "--",
        "some-mcp-server", "--url", "https://app.example.org"
      ]
    }
  }
}
```

The server must send `APP_TOKEN` as its API token, as described above. `mise x` installs the
server on first use and runs it, as `npx` or `uvx` would (`mise x pipx:<package>` for Python
servers). On Windows it also avoids a problem: `npx` is a `.cmd` script there, and ssoxy
starts commands directly, which only finds `.exe` files by name.

Some apps refuse cookie-only calls to their API, for example by answering anything under
their API path without an `Authorization` header with an empty result. ssoxy cannot help with
those, because it sends only your cookies.

## How it works

```mermaid
sequenceDiagram
    participant Tool as MCP server (child)
    participant Proxy as ssoxy on 127.0.0.1
    participant Store as Browser cookie store
    participant Site as https://app.example.org

    Proxy->>Store: Read the named browser's cookies for the site (once, at start)
    Proxy->>Tool: Start the command with the local URL and a token
    Tool->>Proxy: GET /api/json with the token in Authorization
    Proxy->>Site: GET /api/json with your cookies, Origin and Referer set for the site, no token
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
- Other programs and users on the same machine can reach `127.0.0.1` too, so every request
  must carry the random token ssoxy put in the `--token-env` variable. ssoxy removes it
  before forwarding.
- ssoxy reads only the browser you name with `--browser`, and sends cookies only to the site
  you name.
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
wrong with each. Run `ssoxy cookies <url> --browser <browser>` to see that list without
starting anything.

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
   session cookie on a parent domain, allow that domain (`*.example.org`) too. The popup
   also shows whether ssoxy is connected.
4. Run ssoxy with `--browser extension`:

   ```sh
   ssoxy run https://app.example.org --browser extension --token-env APP_TOKEN -- some-mcp-server --url https://app.example.org
   ```

   `ssoxy cookies https://app.example.org --browser extension` lists the cookie names the
   extension would hand over. `--profile` does not apply: the extension answers from the
   profile it runs in.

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
