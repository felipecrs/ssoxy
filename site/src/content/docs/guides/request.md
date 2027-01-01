---
title: Make one request with your session
description: ssoxy request sends one HTTP request to a site with your browser session and prints the answer, as curl would, to try an endpoint or script a call.
sidebar:
  order: 5.5
---

`ssoxy request` is `curl` for a site you are signed in to in your browser: it sends one request with
your session and prints what the site answers. It is for trying an endpoint, and for a script that
needs one call. A tool that makes many requests, or an MCP server, goes through
[`ssoxy run`](/guides/connect-a-tool/) instead.

```sh
ssoxy request https://app.example.org/api/v1/me
```

The URL can be a name from your [config file](/reference/configuration/), which stands for the
site's URL, so `ssoxy request app` is the line above when the site `app` has that URL.

The site has to be in your [`allow` list](/reference/configuration/#allowed-sites), like for every
command that uses your session: a site outside it fails with `site_not_allowed` before ssoxy reads
a cookie, and `ssoxy allow add app.example.org` is the fix.

## Flags

The flags are curl's, so a call you tried with curl reads the same:

| Flag | What it does |
|------|--------------|
| `-X`, `--request METHOD` | The HTTP method. The default is `GET`, or `POST` with a body. `--method` is the other thing: [how ssoxy reads your session](/concepts/methods/). |
| `-H`, `--header 'Name: value'` | A header to send. Repeatable. Not `Authorization`, `Cookie`, `Host` or `Content-Length`: your session is the credential, and ssoxy refuses them before anything is sent. |
| `--data BODY` | The body: text, `@file` to read a file, or `@-` to read standard input. |
| `--json BODY` | A JSON body, in the same forms as `--data`, sent with `Content-Type` and `Accept` set to `application/json`. |
| `-i`, `--include` | Print the status line and the response headers before the body. |

A header you give with `-H` goes to the site as written, also in place of the `Origin`, `Referer` and
`X-Requested-With` that ssoxy sets itself, except that ssoxy silently drops `Connection` (with the
headers it names), `Keep-Alive`, `TE`, `Transfer-Encoding`, `Upgrade` (but `Upgrade: websocket`
gets a `501` `websocket_unsupported`), `Proxy-Authenticate`, `Proxy-Connection` and its own
`ssoxy-sign-in`, and with `--sapisid-origin` sets `Origin` and `Referer` to that origin.

`--method`, `--browser`, `--profile`, `--login-url`, `--ask` and `--notify` are the ones `run`
takes. `request` takes the `cookies` and `extension` methods: the `capture` method takes the screen,
which a script can't expect.

```sh
ssoxy request https://app.example.org/api/search --json '{"q": "air fryer"}'
ssoxy request -X PUT https://app.example.org/api/items/7 --data @item.json -H 'If-Match: 3'
ssoxy request -i https://app.example.org/api/v1/me
```

## The extension asks you to allow the site

With the default method, the browser's extension has its own permission for each site, which only
you can give. When it hasn't, and you can be told (you are at a terminal, or ssoxy may show a card
or a dialog, and you haven't passed `--ask never`), `request` doesn't stop: it says which site on
stderr (and in a notification), brings your browser to the front with the extension's popup open
([when it can](/getting-started/extension/#the-popup-opens-by-itself)), and goes on with the same
call the moment you click Allow, for up to five minutes.
After that, or when nobody can be told, it exits `1` with `site_not_allowed`. A script or an
agent that nobody watches passes `--ask never` to stop at once. [How it
works](/web/errors/#a-site-the-extension-isnt-allowed-on).

## Your session stays with ssoxy

It is a `run` underneath, with the same rules:

- The cookies go to the URL's site and no other, and they are never printed. The request leaves
  through ssoxy's proxy, which adds them.
- A redirect is the site's answer, as for curl without `-L`: ssoxy doesn't follow it, so the session
  never goes to another site by a redirect.
- When the session has expired, ssoxy says so on stderr, with where to sign in and how long to wait
  if a login is too recent to read, prints nothing on stdout and exits `1`, and guides you to the
  login page as [it does for `run`](/reference/dialogs-and-notifications/). Sign in, then run it
  again.
- On a terminal, control characters in the answer show as `\u{…}`, so a site can't write on your
  screen. A pipe or a file gets every byte as it came.

## Exit codes

| Code | Meaning |
|------|---------|
| `0` | The site answered with a status below 400. |
| `1` | You have to act: the session expired, so sign in and run it again, or your [`limits`](/reference/configuration/#limits) refused the request (`not_permitted`), or the site isn't in your [`allow` list](/reference/configuration/#allowed-sites) (`site_not_allowed`), or in the extension, so allow it (it waits up to five minutes for that, [see below](#the-extension-asks-you-to-allow-the-site)). The site said nothing. |
| `22` | The site answered with 400 or more (curl's `--fail` code). The body is printed first. |
| `70` | ssoxy failed: a flag it refuses, no connection, no session to read. Details on stderr. |
| `2` | The arguments are wrong. |

A script tells the site's refusal (`22`) from what you have to do (`1`) and from ssoxy's own
failure (`70`) by the code. `--json` here is curl's, a JSON body to send, so `request` prints no
[JSON envelope](/reference/for-agents/): its stdout is the site's answer, and ssoxy's own failures
are text on stderr. A body over 64 MiB for `--data @file` is refused with `70`, not cut.

See [ADR 0037](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0037-the-command-tree.md).
