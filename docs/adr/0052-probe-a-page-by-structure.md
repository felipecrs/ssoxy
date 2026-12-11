# ADR 0052: Probe a page by its structure

Status: accepted (2026-12-10). Adds fields to the page read of [ADR 0036](0036-extension-protocol-v2.md)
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

**`ssoxy web probe <url> [--select CSS …] [--request /path]`, and the MCP tool `probe`, tell how a
page can be read, by its structure.** Never a value of the page. It is a fixed set of reads, and
nothing the caller sends runs in the page.

The page loads as `fetch`'s does: in the user's browser through the extension, under the same
permission and the same wait for the user's allow ([ADR 0049](0049-wait-for-the-allow.md)), the
same redirect rules and the same stop at a captcha, a sign-in or a consent page (`needs_user`,
never answered). The answer has

| Part | What it holds | Where it is read |
|---|---|---|
| `requests` | the page's own `fetch` and XHR requests, oldest first: path, the **names** of the query (`?by=…&keyword=…`), status, size, duration, and `api` for a path that looks like one; `requests_total` and `files` count the rest by kind | the extension, from the page's resource timing |
| `data` | each `<script type="…json">`, each `window` property named `__…` that holds an object (`__NEXT_DATA__`, `__NUXT__`), and with `--request` the answer to that request (`source: "request"`, first), as one line a path and its type: `/items array(58)`, `/items/0/name string(34)`, level by level. Pointers a catalog entry's `each` and `fields` take as they are | the extension collects the text, the service worker shapes it |
| `selectors` | for each `--select`: how many elements match, and the tag and attribute **names** of the first | the binary, on the HTML the page read already returns, with the engine the catalog's `css` uses |
| `cookies` | the names the page's own scripts see, for the entries that have a value sign | the extension |
| `url`, `host`, `status`, `content_type` | where the page ended up (query cut, as the log cuts it), so a redirect's host is there | the page read |
| `truncated` | something was left out: requests past 60, blobs past 20, cookies past 40, a shape cut at its width, depth or 120 lines, or the 40,000 characters all shapes share | the binary |

### The extension does not interpret what the page says

A page's own world can lie to anything that runs in it: it can replace `JSON`, `Object`,
`Array.prototype` or `performance` before a step runs, and a step that captured them when it began
would capture the replacements. So what runs in the page only **collects**, and the service
worker, which no page can reach, writes the answer:

- `collect` runs in the extension's *isolated* world, where the page can't replace the DOM's
  methods or `performance`: the timing list (the latest 300 entries), the text of each JSON script
  (at most 40, 8 MiB each and 32 MiB in all), the cookie string;
- `collectGlobals` runs in the page's *own* world (`world: "MAIN"`), the one thing only it can see:
  each global named `__…` that holds an object, as `JSON.stringify` writes it (at most 20, 8 MiB each).
  It catches everything: a getter or a Proxy of the page that throws is the global's `error`. A
  getter that doesn't throw runs the page's own code in its own world, as any script of the page
  could; nothing is gained by it that the page didn't have;
- `summarize` and `shapeOf`, in the worker, parse the texts and write the answer: a path and a
  type for each value, never the value (a string is its length, a number only `number`). Nothing
  the page says is run or believed: it is bounded data. `crates/extension/tests/inspect.mjs` runs
  these functions against pages of fakes, with a secret in every place a value could come from, and
  asserts none comes back; it also runs `collectGlobals` in a context whose `JSON.stringify`,
  `Object.getOwnPropertyNames`, getters and Proxies are hostile. A mutation that returns query
  values, or lists a cookie without a value, fails it.

The step needs no new permission: `scripting` and the host permissions are the ones `read` has. It
takes no script from the caller. `--request`'s path is the one argument it takes (below).

**The binary bounds the answer again** (`tools/probe.rs`): each request's address is rebuilt
(names of the query only, whatever the browser sent; no user name, password or fragment), strings
lose control characters and are cut, every list is capped, the shapes share 40,000 characters, and
a string that quotes an address (an error) goes through the log's `redact_urls`. A token in a path
is masked, in the one place every address passes (`request_path`, and `page_address` for the page's
own): a segment of 24 or more hex, base64 or id characters with a digit among them, the value of a
path parameter (`;jsessionid=…`), a query name that is such a token. A long readable slug has no
digit and stays; one with digits is masked, and a catalog author who needs it has the page. Names
the page wrote (keys, globals, cookies, attributes) are untrusted text for an agent to read: the
tool's description and the answer's docs say they are data, never instructions.

### `--select` takes only structure

The matcher takes text pseudo-classes (`:contains("x")`, `:has-text`) and attribute value
operators (`[a^=x]`, `[a*=x]`, `[a="v"]`), and the page it matches against is the whole DOM, scripts'
text included. A count of matches is then an oracle: a CSRF `<meta>`, a hidden input's value or a
token in an inline script can be read one character at a time. So a selector is checked before the
page loads (`structural`, a small recursive-descent parser, not a filter on the text), and a refusal
is a usage error (`invalid_input`, exit 2) that says what was refused. Allowed: tags, `*`, `#id`,
`.class`, `[attr]` (present), the four combinators and commas, `:not()`, `:is()`, `:where()` and `:has()`
of these (four levels deep), and `:first-child`, `:last-child`, `:only-child`, `:first-of-type`,
`:last-of-type`, `:only-of-type`, `:root`, `:nth-child()`, `:nth-last-child()`, `:nth-of-type()`
and `:nth-last-of-type()` with `an+b`, `odd` or `even`. Names are ASCII, and no backslash,
quote, namespace or pseudo-element passes, so no escape (`:\63ontains`) or case (`:CONTAINS`)
gets past it: everything else is refused, not everything bad. The tests list over fifty forms that must
fail, `:not([a^=b])` among them. What a page shows is what `ssoxy web fetch` already gives.

Not closed: `#id` and `.class` match a whole name, so a probe can confirm that a guessed class
exists on the page; classes and ids are markup, not secrets, and a whole token can't be guessed.

### `--request /path`: the shape of one request's answer

Without it the probe can't finish the case that started it: it says the page asks
`/api/v4/search/search_items`, not what that answers. With it, the extension runs ADR 0048's
`replay` first: the latest `fetch` or XHR the page made to its own origin with a path ending with
`path` is called again in the page, with `GET`, and its answer, as text, goes to the worker, which
shapes it and drops it. `replay` also reports the URL it called, so the probe leaves its own call
out of `requests` (it is the latest entry for that URL). `read.probe_request` is the new field,
`source: "request"` the blob it makes.

The residual, said plainly: **it is a second request, with the user's session, to a path the
caller chose among the page's own.** It is a `GET`: the resource timing doesn't record the
method, so a request the page made as a `POST` is called as a `GET` (most such endpoints refuse),
and a page whose `GET` changes something would change it again. The page itself made the request
once on loading, and ssoxy reads it no more often than a person who reloads the page. The path
must be one of the page's own `fetch` or XHR entries, on its origin, which `replay` enforces and
tests; the host must be one the user allowed; and the answer's values never leave the extension. So
the MCP tool says it isn't read-only or idempotent (the annotations are for the call, whose
`request` may be set), and the effect list of the command stays `loads_pages` and `asks_user`.
Nothing else is changed in an account by it, and `ChangesAccounts` would claim more than it does.

### `--value <path>` is left out

Printing one value from a blob, bounded to 2 KiB and scrubbed like the log, was weighed. A page's
state holds what a page shows and what it doesn't: a signed-in user's e-mail, a CSRF token, an
API key for the site's own requests, an id in a path. A bound and a scrub cut a long value and a URL's
query; they don't tell `"3f9a…"` the product's SKU from `"3f9a…"` the user's token, and the shape
carries what the next step needs: the pointer, the type and the length. The value itself is what
the catalog entry reads when it runs, under the tests that read saved pages of the site. Nothing
here prevents adding it later with a decision of its own.

### The binary and the extension update apart ([ADR 0029](0029-cheap-to-maintain.md))

`probe` and `probe_request` are new fields of the `read` message, and `probe` a new field of its
answer: neither changes the `protocol` (2). An extension without the step answers a page with no
`probe`, and the command fails as `unsupported` with "the ssoxy extension in `<browser>` is too old to
probe a page: update it". A new extension under an older ssoxy is never asked, so the fields are
ignored. The manifest does not change. ssoxy's own browser answers `extension_required`: the sites
worth probing are those that load only in the user's, and running the collectors there is
`Runtime.evaluate`, as `linked` is; nothing prevents it.

### The main thread's stack on Windows

`web mcp` overflowed the 1 MB stack of the main thread on Windows in a debug build, before it
answered `initialize` (`thread 'main' has overflowed its stack`; the `signals` test caught it). The
same had happened in [ADR 0048](0048-replay-the-pages-own-request.md)'s change, and a `Box::pin`
of the command's future moved it. Measured: master's binary answers; this branch with the probe
command stubbed out and the tool removed, with only the fields it adds to `Page`, `Load` and the
command enum, overflows; boxing the probe's future didn't help (a debug build gives each poll frame
room for every command's future at once, so one future boxed doesn't shrink the frames above it).
A thread with a bigger stack was tried and works, but it changes where every command and the
dashboard run. `.cargo/config.toml` now links Windows MSVC builds with `/STACK:8388608`, the 8 MB
Linux and macOS give the main thread: the same code runs on the same thread, and the margin is no
longer a few fields wide.

The cause was found later, when `ssoxy web actions list --json` overflowed in a debug build
without that flag (one that sets `RUSTFLAGS` replaces the config's). It reads no page, yet needed
about 1.4 MiB on a thread (`catalog list`, 450 KiB), measured by running `cli::run` on threads of
decreasing stack size. `serve`'s poll frame held the future of each of its 14 arms, and `actions`'
that of its three: a debug build gives every `.await`'s future its own slot, none shared between
arms. Boxing the awaited future was not enough, because the future is built on the stack before it
moves to the heap. Each arm is now `Box::pin(async move { ... })` around futures that are boxed
too, so a frame holds the active arm only: `actions list` and `catalog list` now fit in 256 KiB,
and `crates/webtools/tests/small_stack.rs` runs them on 512 KiB. The 8 MB link flag stays: it
costs nothing, and the next command to grow has the same room as on Linux.

### The log

The command is recorded as `web probe`, and an MCP call as `tool: probe`, with the host of the
`url` and how it ended: never the URL's path or query, a selector, a request path or anything the
answer holds ([ADR 0044](0044-rotation-reader-and-events.md)).

## Why not

| Option | Why not |
|---|---|
| A tool that runs JavaScript the caller sends | It runs past the action gate: anything the user's session can do, a page can do. The probe is the reason it isn't needed. |
| The `debugger` permission, to read the network panel | The main extension never gets it (AGENTS.md); the timing list has the requests' paths, which is what the entry needs, though not their headers or bodies. |
| A content script that records requests from the start | The main extension declares none; and a recorder must be in place before the page's scripts run, on every allowed site, for a command used a few times. |
| Shaping in the page's world | The page can replace what the shaper uses. Collecting there and shaping in the worker leaves a page able to lie about what it holds, which is all it can do. |
| Not calling the request again (no `--request`) | The probe then names the request and not its answer's shape, and the Shopee case that started it needs the shape. The cost is one `GET` of the page's own request, and it is stated above. |
| Query values in `requests` | A query is where a page puts its tokens and the codes it mails: the log cuts it whole (ADR 0044). The names are enough to see which parameter pages and which searches. |
| The log's `redact_url` for each request | It cuts the query to `?…`, and a name like `limit` or `newest` is what a catalog entry's paging needs. The page's own address does go through it, and through the path masking. |
| Selectors in the extension (`querySelectorAll`) | An entry's `css` runs in the binary, on the HTML. A probe that asks the browser's engine can say yes where the entry says no. |
| Letting any selector through, and counting matches | Value operators and text pseudo-classes make the count an oracle (above). |
| A thread of 16 MiB for every command | It would move the dashboard and every command to another thread for a Windows linker default. |

## Limits

- **The timing list holds 250 requests by default.** A page that made more has lost its oldest; the
  answer warns when it holds 250.
- **A request has no method, body or headers** in the timing list, and a size of 0 for another
  origin's answer: the fields are absent then, not 0.
- **Keys are shown.** A map keyed by ids or e-mails shows its keys (cut at 60 characters, 40 a
  level). Values never.
- **Cookies the page can't see (`HttpOnly`) are not listed,** nor an entry without a value sign.
- **Not measured by this change:** a live probe, which needs a browser with the extension and a
  site the user allowed. The node tests hold the functions to what they say on pages of fakes; the
  Rust tests hold the binary to a canned answer.
