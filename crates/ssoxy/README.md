# ssoxy

Run CLIs, MCP servers and scrapers with the session you're already signed in to in your browser, so they need no API token and you never copy a cookie. `ssoxy` starts your command behind a proxy on `127.0.0.1` and sends each request to the real site with your browser's session attached.

`ssoxy web mcp` is an MCP server of its own: web search, pages as Markdown, and product, hotel, flight and cashback search, loaded by your own browser.

## Install

```sh
cargo binstall ssoxy                # the release's own build, no compiler needed
cargo install --locked ssoxy        # builds from source
```

[More ways to install](https://ssoxy.felipecrs.com/getting-started/install/): a one-line script, mise, Homebrew, or the archives on the [releases page](https://github.com/felipecrs/ssoxy/releases).

`cargo install` compiles BoringSSL, which needs CMake, a C++ compiler, `libclang` and Git, and NASM on Windows x86_64. It builds with Cargo's default settings, not the release's: the archives are size-optimized and stripped, abort on a panic, and on Windows link the C runtime statically with an 8 MB main-thread stack. Use `cargo binstall` for the release's own binary.

## Links

- [Documentation](https://ssoxy.felipecrs.com)
- [Source and issues](https://github.com/felipecrs/ssoxy)
- [Security model](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md)
- MCP Registry name: `mcp-name: io.github.felipecrs/ssoxy`
