---
title: Methods
description: The three ways ssoxy reads your session (extension, cookies, capture) and what each costs.
sidebar:
  order: 2
---

Each method borrows the session a different way, with different trade-offs in reliability and in
what it does on your machine. `--method` picks one, and so does `method` in the
[config file](/reference/configuration/), at the top or for one site.

| | `extension` (default) | `cookies` | `capture` (experimental) |
|-|-----------------------|-----------|--------------------------|
| How | A browser extension and a small native helper hand the cookies over | Reads and decrypts the browser's own cookie store | Copies the session on screen through the browser's DevTools |
| Browsers | Chrome, Edge, Brave, Chromium, while running | Chromium-based and Firefox ([table](/reference/browsers/)) | Chromium-based |
| Sees a new login | At once | 12 to 30 seconds later ([why](/concepts/how-it-works/#how-soon-a-new-login-counts)) | At its next read, up to a minute later |
| Needs | The [extension set up](/getting-started/extension/) once, and `--browser` when it runs in several | `--browser` | `--browser`, and `--attach` or `--launch` |
| Subcommands | All | All | `run` and `mcp` only |

Each has one job. `extension` is for everyone who can add the extension. `cookies` is for when you
can't or won't: it reads the browser's own cookie store with nothing installed, and it is the only
way to read Firefox. `capture` is the fallback for when neither works, for example when an admin
hasn't approved the extension and the cookie store can't be read (Chrome and Edge 127 and later on
Windows). It stays supported but is experimental and isn't the priority: new features reach
`extension` and `cookies` first, and `capture` gets them when that is cheap
([ADR 0029](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0029-cheap-to-maintain.md)).

## extension

The default on every OS. The ssoxy extension reads the cookies of the sites you allowed in its
popup, from your running browser, and hands them to ssoxy through the browser's native messaging. It
needs no prompt per run and sees a new login at once, and it is one extension an IT department can
review and allow. See [Set up the extension](/getting-started/extension/) and
[ADR 0002](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0002-browser-extension.md).

## cookies

Reads and decrypts the browser's own cookie store, which `--browser` names, with nothing installed in
the browser and nothing running. The only method that also reads Firefox. On Windows it can't read
Chrome or Edge 127 and later, which encrypt their cookies with App-Bound Encryption, and it reads
other Chromium browsers there only while they are closed. See
[Supported browsers](/reference/browsers/).

## capture

Copies the session once on screen, in your own browser, through its DevTools (the page's request,
copied as cURL or, on Linux, read from the Headers pane), then replays it for every method, not only
GET. It gets `HttpOnly` cookies without reading the cookie store, but only the ones the browser
sends to the capture URL, and it needs DevTools allowed and in English.

- It runs on Windows, macOS (where it needs the Accessibility permission) and Linux on Wayland
  (GNOME and KDE Plasma).
- It drives DevTools with keystrokes and the accessibility tree, not the mouse, and takes the
  keyboard for a few seconds at start and on expiry, after a
  [dialog](/reference/dialogs-and-notifications/#dialogs) asks you.
- It needs `--browser`, a Chromium-based one, and `--attach`, to use your running browser, or
  `--launch`, to start it.
- On Windows and macOS the copied command passes through the clipboard. ssoxy clears the clipboard
  after every capture, even a failed one, and on Windows asks clipboard history (Win+V) to delete
  the copy, and refuses to run while every copy is synced to the cloud clipboard. A program watching
  the clipboard or a macOS clipboard manager can still see it; see
  [The clipboard, for the capture method](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#the-clipboard-for-the-capture-method).
- On Linux it reads the request's `Cookie` header from DevTools over the accessibility bus instead,
  and the clipboard is never involved.

See [ADR 0007](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0007-visible-cookie-capture.md)
and [ADR 0009](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0009-wayland-screen-methods.md).

## Why these three

[ADR 0025](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0025-consolidate-the-methods.md)
records why these three are the ones left, and why they ship as one binary;
[ADR 0027](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0027-extension-by-default.md) why
`extension` is the default.
