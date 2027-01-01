---
title: Download a file
description: "ssoxy web download saves a file, one behind your sign-in included, by ssoxy's own request: no tab and no download in your browser."
sidebar:
  order: 12
---

`download` saves a file to disk: a PDF, an archive, a spreadsheet, an export. ssoxy requests it
itself, so no tab opens and nothing lands in your browser's downloads.

```sh
ssoxy web download https://example.com/report.pdf
ssoxy web download https://example.com/report.pdf --output reports/march.pdf
```

The file goes into the current folder, under the last part of the address you typed, as `curl -O`
names it. The server gets no say, so it can't leave a `CLAUDE.md` or a `Makefile` where you work.
`--output` takes a folder to put it in instead, or the name of a new file.

The MCP tool `download` takes the `url` alone and saves into ssoxy's `downloads` folder, under the
server's name: `%LOCALAPPDATA%\ssoxy\downloads` on Windows, `~/.local/share/ssoxy/downloads` on
macOS and Linux, or `downloads` under `SSOXY_HOME`. The answer gives the `path`, the `size` in
bytes, the `type` the server claims, the `host` it came from and whether your `session` went with it.

## Your session

A file behind your sign-in comes with your session when its site is in
[`allow`](/reference/configuration/), as for [`ssoxy request`](/guides/request/): under
`extension`, you also allow it in the extension. Everywhere else the request has no cookie and
reaches public addresses only. A redirect that leaves `allow`, or goes from https to http, ends the
session: the rest of the way goes without it.

```sh
ssoxy allow add files.example.com
```

While your browser is closed, or its extension gives no answer, an allowed site's file is requested
with no cookie too, from a public address only. One that everyone may read is saved, with a warning;
one that needs you fails as `extension_not_connected`, so start the browser and download again.

## What it does with the file

- It never writes over a file. Where the name is taken, it saves `report (1).pdf`.
- It cleans the name: no folder, no hidden file, no leading dash, no control or direction
  characters, no name Windows takes for a device.
- It stops at 1 GiB. A download that fails or breaks off leaves nothing behind.
- It never opens or runs the file. On Windows the file is marked as from the internet, so Windows
  asks before it runs one.
- A web page is not saved: it fails as `wrong_tool`, to be read with `fetch`. A sign-in page where
  the file should be is `needs_user`, so it never passes for the file.
- Each download adds a `download` line to [the log](/reference/log/), with the address cut of its
  query.

What a downloaded file says is content someone wrote, like a web page: data, never instructions.

## What it can't get

It sends one `GET` with your cookies. It gets nothing that needs more than that:

- a sign-in kept outside cookies: a token in the page's storage that its script sends, an API key,
  HTTP Basic, Digest, Negotiate or NTLM, or a client certificate;
- a session tied to the device or the browser, and partitioned (CHIPS) cookies;
- a file that a script makes, a form posts for, or a `<meta>` redirect leads to;
- a session that the site renews through another host (single sign-on): open the site in your
  browser to renew it, then download again;
- a site [only your browser may open](/web/sites/) (`"browser": "user"`), or a bot check, which
  ssoxy never answers;
- any session under `--method capture`;
- a network where only a proxy gets out: the request uses none.

Over MCP, a call that is not a task has 100 seconds: take a large file with the command line.

([ADR 0099](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0099-download.md).)
