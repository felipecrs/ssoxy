---
title: Security model
description: What ssoxy protects your session from, and why reading your own cookies on your own machine is not what an infostealer does.
sidebar:
  order: 3
---

ssoxy gives a command the access you already have in your browser on this machine, and nothing
more. It defends against callers that don't share your access:

- **Web pages open in your browser** could try to reach the proxy (CSRF, DNS rebinding). At ssoxy's
  own names, a loopback `Host` or `ssoxy.invalid` as the command's proxy, ssoxy rejects any request
  that carries a browser `Origin` or `Sec-Fetch-Site` header, except on `mcp`'s own sign-in page,
  which has its own checks ([`serve`](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#serve)),
  and it refuses a request for any other host unless it comes through `{proxy}` with the token.
  Inside the HTTPS tunnel to the site, those headers decide whether a request gets your session, and
  an `http://` request through `{proxy}` to another host goes out as it came, without your session,
  except to a loopback, private or other special-use address, which ssoxy refuses. A request another
  site's page sent never opens the login page or notifies
  ([HTTPS through the proxy](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#https-through-the-proxy)).
- **Other programs and users on the same machine** can reach `127.0.0.1` too, so every request must
  carry the random token ssoxy put in place of `{token}`. ssoxy removes it before forwarding. With
  `--allow-anonymous`, a request with no token at all goes to the site without your session.
- **Other sites** never get your cookies: ssoxy reads only the browser the extension runs in, or the
  one you name with `--browser`, and sends cookies only to the site you name.
- **Disks and logs** never see a cookie value: values never go to disk, logs or error messages, and
  the command never sees the site's `Set-Cookie` headers.

## The extension

The extension has no access to any site until you allow it in its popup, and you can remove a site
there. It has no content scripts and never has the `debugger` permission. It hands cookies, or a
page it read in a background tab, only to the ssoxy program on the same computer, through the
browser's native messaging, and sends nothing to the developer or anyone else. See
[The extension method](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#the-extension-method)
and the [privacy policy](https://github.com/felipecrs/ssoxy/blob/master/PRIVACY.md).

## Infostealers use the same mechanism

Reading a browser's cookies and replaying them is also how infostealer malware works. The difference
is who runs it and where the cookies go: here, nowhere off your machine. ssoxy also refuses what
only malware needs, such as injecting code into Chrome to get around App-Bound Encryption on Windows
([Supported browsers](/reference/browsers/)).

## The full model

[SECURITY.md](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md) covers every threat and
protection in full: the HTTPS tunnel and its CA, calls without the token, CSRF tokens, the screen
and the clipboard for the capture method, macOS Keychain prompts, `serve`, `ssoxy web`, and how to
verify a release. It also says how to report a vulnerability.
