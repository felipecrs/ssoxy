---
title: Security model
description: What ssoxy protects your session from, and how it differs from an infostealer.
sidebar:
  order: 3
---

ssoxy gives a command the access you already have in your browser on this machine, and nothing
more. It defends against callers that don't share your access:

- Web pages open in your browser could try to reach the proxy (CSRF, DNS rebinding). At ssoxy's
  own names, a loopback `Host` or `ssoxy.invalid` as the command's proxy, ssoxy rejects any request
  that carries a browser `Origin` or `Sec-Fetch-Site` header, except on `mcp`'s own sign-in page,
  which has its own checks ([`mcp --port`](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#serving-over-http)),
  and from `ssoxy request` itself, which has the token and sends the headers you give it, and it
  refuses a request for any other host unless it comes through `{proxy}` with the token.
  Inside the HTTPS tunnel to the site, those headers decide whether a request gets your session, and
  an `http://` request through `{proxy}` to another host goes out as it came, without your session,
  except to a loopback, private or other special-use address, which ssoxy refuses. A request another
  site's page sent never opens the login page or notifies
  ([HTTPS through the proxy](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#https-through-the-proxy)).
- Other programs and users on the same machine can reach `127.0.0.1` too, so every request must
  carry the random token ssoxy put in place of `{token}`. ssoxy removes it before forwarding. With
  `--allow-anonymous`, a request with no token at all goes to the site without your session.
- Other sites never get your cookies: ssoxy reads only the browser the extension runs in, or the
  one you pick with `--browser`, and sends cookies only to the site you name.
- `ssoxy run`, `mcp <url>`, `request` and `cookies` read a site's cookies only if its host is in
  your `allow` list, which only you write (`ssoxy allow add`, your yes to a question, or **Allow**
  on ssoxy's card): a command
  for a site outside it stops with `site_not_allowed` before reading anything. `ssoxy web`
  [has its own rules](/concepts/threat-model/#what-stops-it). [The allow list](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#the-allow-list)
  says what an agent with a shell can still do.
- A host can be read-only, or scoped to paths, with [`limits`](/reference/configuration/#limits):
  ssoxy then refuses a request before your session goes with it. It trusts the site to change
  nothing on a `GET`, and can't check what a page's own scripts or an allowed `POST` do
  ([what it doesn't cover](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#read-only-hosts-and-paths)).
- Cookie values never go to logs or error messages, and the command never sees the site's
  `Set-Cookie` headers. ssoxy writes no cookie to disk, except that reading Firefox's cookies copies
  Firefox's own database for a moment (see [Firefox](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#firefox)).

## The extension

The extension has no access to any site until you allow it in its popup, and you can remove a site
there. It never offers, and ignores, a permission on a public suffix such as `*.com.br`, which would
allow every site under it. It runs no content scripts on its own (only in a tab it opened to read an
allowed page) and never has the `debugger` permission. It hands cookies, or a
page it read in a background tab, only to the ssoxy program on the same computer, through the
browser's native messaging, and sends nothing to the developer or anyone else. See
[The extension method](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#the-extension-method)
and the [privacy policy](https://github.com/felipecrs/ssoxy/blob/master/PRIVACY.md).

## Infostealers use the same mechanism

Infostealer malware also reads a browser's cookies and replays them, from somewhere else, after
copying them off the machine. ssoxy runs as your own command, keeps the cookies in memory and sends
them only to the site you named. It also refuses what only malware needs, such as injecting code
into Chrome to get around App-Bound Encryption on Windows
([Supported browsers](/reference/browsers/)).

## For a security or IT review

- [Threat model](/concepts/threat-model/): what a prompt-injected agent can do, what stops it and
  what doesn't.
- [Extension permissions](/concepts/extension-permissions/): each one and what it is used for.
- [Verify a release](/concepts/verify-a-release/): attestations and signatures.

## The full model

[SECURITY.md](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md) covers every threat and
protection in full: the HTTPS tunnel and its CA, calls without the token, CSRF tokens, the screen
and the clipboard for the capture method, macOS Keychain prompts, `mcp --port`, `ssoxy web`, and how to
verify a release. It also says how to report a vulnerability.
