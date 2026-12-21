# ssoxy

Run CLIs, MCP servers and scrapers with the session you're already signed in to in your browser, so they need no API token and you never copy a cookie.

This package is the `ssoxy` program. `npm install -g ssoxy` puts `ssoxy` on your `PATH`. It supports Linux with glibc, macOS and Windows, on x64 and arm64. npm installs the build for your system as an optional dependency, `@ssoxy/<os>-<cpu>`, so `npm install` must not run with `--omit=optional`.

```sh
npm install -g ssoxy
ssoxy --version
```

`ssoxy setup` registers the program that runs it with your browser. Run it from `npm install -g`, not from `npx`, whose copy is in a cache that npm may delete.

After `npm install -g ssoxy`, an MCP host starts the web search and fetch server with `ssoxy web mcp`. The MCP Registry entry runs it as `npx -y ssoxy web mcp`, which needs no install.

[Documentation](https://ssoxy.felipecrs.com) · [Other ways to install](https://ssoxy.felipecrs.com/getting-started/install/) · [Source](https://github.com/felipecrs/ssoxy)
