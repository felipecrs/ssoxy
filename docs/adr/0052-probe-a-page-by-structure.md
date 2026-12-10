# ADR 0052: Probe a page by its structure

Status: accepted (2026-12-10). Adds a field to the page read of [ADR 0036](0036-extension-protocol-v2.md)
and a command to the tree of [ADR 0037](0037-the-command-tree.md). Follows from
[ADR 0048](0048-replay-the-pages-own-request.md), whose first step was finding where Shopee's data
comes from.

## Context

Finding that Shopee's results come from `GET /api/v4/search/search_items` took the browser's
network panel, a debugger and scripts typed into the page (#239): which requests the page makes,
which JSON it carries in script tags and globals, and which selectors match. That is what anyone
writing a catalog entry for a site needs, and an agent asked to write one has none of it without
arbitrary JavaScript in the user's browser. Arbitrary JavaScript is what ssoxy never gives an agent:
it would run past the action gate ([ADR 0019](0019-agent-actions.md)), and the main
extension has no `debugger` permission and declares no content script (AGENTS.md).

## Decision

**`ssoxy web probe <url> [--select CSS …]`, and the MCP tool `probe`, tell how a page can be read,
by its structure.** Never a value of the page. It is a fixed set of reads, and nothing the caller
sends runs in the page.

The page loads as `fetch`'s does: in the user's browser through the extension, under the same
permission and the same wait for the user's allow ([ADR 0049](0049-wait-for-the-allow.md)), the
same redirect rules and the same stop at a captcha, a sign-in or a consent page (`needs_user`,
never answered). The answer has

| Part | What it holds | Where it is read |
|---|---|---|
| `requests` | the page's own `fetch` and XHR requests, oldest first: path, the **names** of the query (`?by=…&keyword=…`), status, size, duration, and `api` for a path that looks like one; `requests_total` and `files` count the rest by kind | the extension, from the page's resource timing |
| `data` | each `<script type="…json">`, and each `window` property named `__…` that holds an object (`__NEXT_DATA__`, `__NUXT__`), as one line a path and its type: `/items array(58)`, `/items/0/name string(34)`. Pointers a catalog entry's `each` and `fields` take as they are | the extension: the one shaper walks both |
| `selectors` | for each `--select`: how many elements match, and the tag and attribute **names** of the first | the binary, on the HTML the page read already returns, with the engine the catalog's `css` uses |
| `cookies` | the names the page's own scripts see | the extension |
| `url`, `host`, `status`, `content_type` | where the page ended up (query cut, as the log cuts it), so a redirect's host is there | the page read |

**One new step in the extension, `inspect`, with no new permission.** It runs in the page's own
world through `chrome.scripting.executeScript`, as `replay` does (ADR 0048): the world holds the
page's globals and its timing list as the page sees them. It takes no argument and runs no text it
is sent. What the HTML already shows (selectors, the script tags' text) is not read there a second
time: the step is only for what HTML can't say. Its shaper writes a path and a type for each value
and never the value: a string is its length, a number only `number`, an object its keys. It does
not call a getter (the page's code), cuts at depth 6, 40 keys, 120 lines and 20 blobs, and says it
did with a last line `…`. `crates/extension/tests/inspect.mjs` runs the real function against a page
of fakes, with a secret in every place a value could come from, and asserts it never comes back; a
mutation that returns query values or string text fails it.

**The binary bounds the answer again.** The page's world can lie to the step as it can to any
script: the answer is data. The binary rebuilds each request's address (names only, whatever
the browser sent: no value, no user name or password, no fragment), strips control characters,
cuts every string and every list, and never acts on what it reads. The URL of the page it answers
for goes through the log's `redact_url`.

**`--value <path>`, printing one value from a blob, is left out.** A page's state holds what a page
shows and what it doesn't: a signed-in user's e-mail, a CSRF token, an API key for the site's own
requests, an id in a path. A bound of 2 KiB and a scrub like the log's cut a long value and a URL's
query; they don't tell `"3f9a…"` the product's SKU from `"3f9a…"` the user's token, and the shape
carries what the next step needs: the pointer, the type and the length. The value itself is what
the catalog entry reads when it runs, under the tests that read saved pages of the site, and what
`ssoxy web fetch` already gives for what a page shows. An agent that needs one value to write
an entry writes the entry with its pointer and runs the case. Nothing here prevents adding it later
with a decision of its own.

**The extension and the binary update apart ([ADR 0029](0029-cheap-to-maintain.md)).**
`probe` is a new field of the `read` message and `probe` a new field of its answer: neither changes
the `protocol` (2). An extension without the step answers a page with no `probe`, and the
command fails as `unsupported` with "the ssoxy extension in `<browser>` is too old to probe a page:
update it", as the other steps say it. A new extension under an older ssoxy is never asked, so
the field is ignored. The manifest does not change.

**Only the user's browser.** ssoxy's own browser answers `extension_required`: the sites worth
probing are those that load only there (Shopee), and running `inspect` in the own browser means
shipping its text to the binary as well. Nothing here prevents it: `Runtime.evaluate`, as `linked`
is.

**Commands run on a thread with a 16 MiB stack.** `web mcp` overflowed the 1 MB stack of the main
thread on Windows in a debug build when this tool was added (`thread 'main' has overflowed its
stack`, before it answered `initialize`; `signals`' test caught it), as it had for [ADR
0048](0048-replay-the-pages-own-request.md)'s fields a week earlier, which a `Box::pin` of the
command's future then fixed. `block_on` polls the whole command on its caller's stack, and a
debug build gives each poll frame room for every command's future at once, so each command or
tool added makes the sum larger, and boxing one future does not shrink the frames above it. The
thread's stack is reserved, not used: the OS pages it in as it grows.

**The log** records the command as `web probe`, and an MCP call as `tool: probe`, with the host
of the `url` and how it ended: never the URL's path or query, a selector, or anything the answer
holds (ADR 0044).

## Why not

| Option | Why not |
|---|---|
| A tool that runs JavaScript the caller sends | It runs past the action gate: anything the user's session can do, a page can do. The probe is the reason it isn't needed. |
| The `debugger` permission, to read the network panel | The main extension never gets it (AGENTS.md); the timing list has the requests' paths, which is what the entry needs, though not their headers or bodies. |
| A content script that records requests from the start | The main extension declares none; and a recorder must be in place before the page's scripts run, on every allowed site, for a command used a few times. |
| Query values in `requests` | A query is where a page puts its tokens and the codes it mails: the log cuts it whole (ADR 0044). The names are enough to see which parameter pages and which searches. |
| The log's `redact_url` for each request | It cuts the query to `?…`, and a name like `limit` or `newest` is what a catalog entry's paging needs. The page's own address does go through it. |
| One shaper in the extension and one in the binary | Two copies to keep alike. The extension shapes everything it reads of the page's JSON; the binary shapes nothing and only bounds. |
| Selectors in the extension (`querySelectorAll`) | An entry's `css` runs in the binary, on the HTML. A probe that asks the browser's engine can say yes where the entry says no. |

## Limits

- **The timing list holds 250 requests by default.** A page that made more has lost its oldest; the
  answer warns when it holds 250.
- **A request has no method, body or headers** in the timing list, and a size of 0 for another
  origin's answer: the fields are absent then, not 0.
- **Keys are shown.** A map keyed by ids or e-mails shows its keys (cut at 60 characters, 40 a
  level). Values never.
- **Cookies the page can't see (`HttpOnly`) are not listed.** It is the page's view.
- **Not measured by this change:** a live probe, which needs a browser with the extension and a
  site the user allowed. The node test holds the step to what it says on a page of fakes; the Rust
  tests hold the binary to a canned answer.
