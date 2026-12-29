# ADR 0099: `download` saves a file by ssoxy's own request

Status: accepted (2026-12-29).

## Context

An agent could read a page or a PDF's text, but not get a file. A tab that reaches one saves it in
the user's browser, which [ADR 0096](0096-no-tab-for-a-file.md) stopped, and `ssoxy request` prints
a body through a child process: no name, no cap and nothing for an MCP host with no shell.

## Decision

`ssoxy web download <url>` and the MCP tool `download` send a `GET` of ssoxy's own, with the quiet
client's Chrome fingerprint ([ADR 0058](0058-quiet-fetch.md)), and write the body to a new file.
Never a tab, never a download in the user's browser, under any method.

- **The session** goes to a host in `allow`, the rule of `run` and `request`
  ([ADR 0040](0040-one-allow-list.md)), read at each call, with `limits`
  ([ADR 0092](0092-read-only-hosts-and-paths.md)) checked on each hop. Under `extension` the user
  also allows it there; the command waits for the click as `run` does, and the MCP tool does not,
  since `request_access` asks. A site's `session_paths` do not narrow it: they scope the pages a
  catalog entry reads, and `request` doesn't have them either.
- **Elsewhere there is no cookie**, and the request reaches public addresses only, as for a page
  outside `allow` ([ADR 0066](0066-anonymous-first-under-the-extension.md),
  [ADR 0094](0094-pages-that-need-no-session-never-ask.md)). The session stops at the first hop outside
  `allow`, or at a redirect from https to http, and does not come back after it.
- **A site only the user's browser opens** ([ADR 0085](0085-a-site-of-the-users-browser-loads-there-whatever-allow-says.md))
  is never requested.
- **HTML that is not an attachment is not a file.** An expired session answers 200 with a sign-in
  page, which would be saved as `report.pdf`. It is `needs_user` when the page asks for a password
  or an allowed address led to another site, else `wrong_tool`.
- **On disk:** over MCP into `downloads` in ssoxy's data folder, under a cleaned name; on the
  command line into the current folder or `--output`. Unless `--output` names the file, its name is the last part of
  the address as typed, as `curl -O` has it: the current folder is often a project, where a name the
  server chose (`Content-Disposition`, or where it redirects) could plant a `CLAUDE.md`, a
  `conftest.py` or a `Makefile`. The file is created with `create_new`, so nothing is written over, a
  link included. 1 GiB at most, 60 s of silence at most, and a partial
  file is deleted. On Windows it gets the `Zone.Identifier` mark a browser gives a download.
- **The log** gets a `download` line: the address through `redact_url`
  ([ADR 0044](0044-rotation-reader-and-events.md)), the host, the size and whether the session went. Never the
  file's name.

`crates/webtools/tests/no_fallback.rs` now names `download.rs` as the one user of the quiet client
besides the browser: it reads responses, and builds no client.

## Evidence

Lab servers on the loopback, 2026-12-29, Windows 11 (`download::tests`): a file behind a cookie is
saved through a redirect with a stand-in session; without the host in `allow` no request carries the
cookie and the answer is `site_not_allowed`; a redirect to this machine by another name is refused
before it is requested; a sign-in page, a web page, a 404 and a body cut short leave nothing on
disk. The stand-in replaces the browser's cookie store and the extension: no real signed-in site
was downloaded from.

## Not built

- Sign-ins that are not cookies, scripts and form posts: see [the page](../../site/src/content/docs/web/download.md).
- A proxy: the quiet client has none, so a network that allows only its proxy gets no download.
- Waiting for the user to sign in, then going on: the call ends `needs_user`.
- Resuming, and pacing between downloads: each call is one request and its redirects.
