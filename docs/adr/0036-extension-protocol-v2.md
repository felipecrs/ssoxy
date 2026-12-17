# ADR 0036: Extension protocol v2

Status: accepted (2026-12-09). Replaces the first message of [ADR 0028](0028-one-endpoint-per-browser.md)
and the `protocol` check of [ADR 0029](0029-cheap-to-maintain.md), which nothing enforced. Comes
from the 0.11 audit, items 23 and 24.

## Context

The messages between the extension, its native messaging host and `ssoxy` had no schema. What each
side meant was read from which keys were there: the host sent `{id, act}`, `{id, url, read}` or
`{id, url}`, the extension answered `{id, page}`, `{id, cookies}` or `{id, error}`, and `ready`,
`error` and `hello` were keys too. Every addition kept to ADR 0029's rule (a new field, or a new
kind of request, never a changed meaning), and under that rule the guessing would be permanent.

Three things went wrong with it:

- An extension that doesn't know a kind of request reads the next best thing. The store's 0.4.0
  reads every `{id, ...}` as `{id, url}`, so for `{id, act}` it runs `new URL(undefined)` and
  answers `{"error": "not a URL: undefined"}` (checked with node on the 0.4.0 `answer()`). ADR
  0029 admits it.
- `protocol` was announced and never read. No Rust code looked at it, so a feature that needs a
  newer extension would have had nothing to check.
- `ssoxy` found "the user hasn't allowed this site" by the start of an English sentence
  (`the ssoxy extension is not allowed to read `), so rewording `allowed()` in `background.js`
  silently turned an ask-the-user error into a failure.

What the releases send (read from the tags):

| Extension | First message | Error answer |
|---|---|---|
| 0.4.0 to 0.9.0 (0.4.0 is in both stores) | none | `{id, error}` |
| 0.10.0 | `{browser}` | `{id, error}` |
| master before this ADR | `{browser, protocol: 1, version}` (never released) | `{id, error}` |

## Decision

### Every message has a `type`

The kind is never inferred from keys. The protocol is the one the native messaging framing already
carries (a 32-bit length, then UTF-8 JSON), and it is the same on both hops: extension to host,
and `ssoxy` to host.

| Message | From → to | Fields besides `type` |
|---|---|---|
| `hello` | extension → host, first | `protocol`, `version`, `browser` (`null` for a browser ssoxy doesn't know) |
| `ready` | host → extension | `protocol`, `version`, `browser`, and `update_extension` when the extension is older than ssoxy needs ([ADR 0079](0079-the-binary-tells-the-extension-when-to-update.md)) |
| `error` | host → extension, instead of `ready` | `protocol`, `version`, `code`, `error` |
| `cookies`, `read`, `act` | host → extension, and `ssoxy` → host | `id` (to the extension), `url`, `read` or `act` |
| `cookies`, `read`, `act` | extension → host → `ssoxy`: the answer | `id` (host only), the payload: `cookies`, `page`, or the step's fields |
| `error` | the answer to any request | `code`, `error`, and `id` to the host |
| `status` | `ssoxy` → host, and the answer | `protocol`, `version`, `browser`, `extension: {protocol, version}` |
| `status` | popup → worker | the worker answers `{status, code, host, protocol, ...}` |

`status` replaces the host's `{hello: true}`. `error` keeps its text in `error`, the key every
extension up to now reads, which is how a refusal reaches the popup of an old extension.

### `protocol` is required, and the two sides must speak the same one

The extension says its `protocol` in `hello` and the host its own in `ready`. A `hello` with no
`protocol`, or any first message with no `type`, counts as protocol 0, as ADR 0029 said. Both
numbers must be equal; this one is **2**. Protocol 1 was ADR 0029's number and was never released.

The number changes only for a change that breaks the messages. A new field, or a new `type`, doesn't
change it: an extension that doesn't know a request's `type` answers `unsupported`, and `ssoxy`
says to update the extension in that browser. That is the feature check ADR 0029 meant, without a
number to raise for each feature. It matters because an extension update waits days in the stores,
and equality of the number would stop every user in that time if it changed for each feature.
What a newer ssoxy uses of an extension without a new request type (a field the old one ignores) is
told by the extension's version instead: [ADR 0079](0079-the-binary-tells-the-extension-when-to-update.md).

When they differ, the older one updates:

- The host refuses an extension whose `protocol` is lower (or missing) with `protocol_mismatch`,
  and one that is higher the same, which says to update ssoxy. It sends the extension an `error`
  with that `code` and its own `protocol` and `version`, keeps its endpoint, and answers every
  request of `ssoxy` with it. `ssoxy` then says "update the extension" and names the browser,
  because it reaches a live host that knows it. (An `error` that exits instead would leave `ssoxy`
  with "could not reach the extension".)
- The extension, whose host answers `ready` with another protocol, or with no `type` (a host older
  than this ADR), serves nothing and answers each request with `protocol_mismatch`. A host that is
  older than the extension keeps running until its port closes, so the extension lets it go at its
  next connect, when the popup opens or the minute alarm fires: that starts the binary on disk,
  which an update of ssoxy has replaced, and no browser restart is needed. It does so once a
  host has run for a minute, and so once a minute at most: the welcome page asks for the status
  every three seconds, and an ssoxy that isn't updated yet would be started and stopped each time,
  with the host it replaces perhaps still holding the endpoint. A host that is newer stays connected, to tell
  `ssoxy` to update the extension. The popup says
  "Update ssoxy" when the host is older than it supports, or announced nothing, and "Update the
  extension" when it is newer: that is the side that has to change, and the extension can't change
  itself. Both give the version that comes with the other side.
- A request of an `ssoxy` that sends no `type` (before 0.11) gets `protocol_mismatch` too, with
  "Update ssoxy".

### Every error answer has a `code`

`code` is a stable name; `error` is the words, and nothing matches those. The ones `ssoxy` acts on:

| `code` | From | Meaning, and what `ssoxy` does |
|---|---|---|
| `site_not_allowed` | extension | The user hasn't allowed the site: `NotAllowed`, which the web tools turn into `site_not_allowed` and an ask. |
| `protocol_mismatch` | host, extension | See above. Shown as it is: it names who updates. |
| `unsupported` | extension | A request `type`, or an action op, it doesn't know: "update the extension", naming the browser. |
| `tab_gone`, `tab_handed` | extension | An action's tab closed, or handed to the user: `ssoxy` ends the action with its own words. |
| `endpoint_taken`, `endpoint_failed` | host | Why it can't listen, in the extension's popup. |
| `no_answer`, `bad_request` | host | The extension didn't answer in time; the request was not one. |
| `too_large` | extension, host | The answer is longer than the host reads (64 MiB, which Chrome documents towards a host). The extension sends this instead of an answer of over 20 million characters, and the host for the one an older extension sent whole, which it reads through so the stream stays in step: before, it ended, and every action run with it. It reads through up to 256 MiB and ends the host past that: a stream out of step is read as text, and four bytes inside a message of the extension's compact JSON are all at least 0x20, so as a length at least 0x20202020 (about 514 MiB), which any cap below that refuses. |

The extension names others (`invalid_url`, `read_failed`, `tab_busy`, `out_of_scope`,
`frame_missing`, `tab_unguarded`, `not_a_web_page`, `bad_request`, `failed`); `ssoxy` shows them
with their text as `ExtensionFailed { code, message }`. A new code needs no change in `ssoxy`.

### The extensions in the stores

There is no shared endpoint any more. It existed so that a host hearing nothing for two seconds
served an extension that doesn't say its browser, as 0.4.0 doesn't. Hearing nothing is now the
answer: the host waits two seconds for `hello` (the extension sends it as it connects), treats
silence as protocol 0, and refuses as above, on the endpoint of a browser it can't name. The
extension that does name no browser, `"browser": null`, is one ssoxy doesn't know (an Opera or a
Vivaldi), and keeps an endpoint of its own.

So the store's 0.4.0 stops serving cookies with ssoxy 0.11, and refuses outright, not only in some
cases. Until the stores approve the 0.11 extension, a store user has no extension method: they can
load the extension unpacked (`ssoxy setup --unpacked`), or read the cookie store with `"method": "cookies"`.
That is the cost of dropping the compatibility, and its users have a way out: the 0.4.0 popup shows "the ssoxy extension (in a
browser that doesn't say which it is) is too old for ssoxy 0.11.0 ... Update the extension" (it
shows whatever `error` the host sends, which is how a refusal reaches it), `ssoxy` says the same
when it runs, and Chrome and Edge update a store extension by themselves once the stores serve
the 0.11 one. Until then `ssoxy setup --unpacked` writes the matching extension for loading unpacked.

A silent extension can't say its browser, so its host binds the endpoint of a browser ssoxy doesn't
know, which a `"browser": null` extension shares. With `--browser chrome` and 0.4.0 in Chrome,
`ssoxy` can't tell the endpoint is Chrome's. It asks that host for the protocol its extension
announced, and when it is not this one says it is too old and may be Chrome's, to update it. Two
browsers that both run 0.4.0 can't both serve: the second gets `endpoint_taken`, in its popup.
Nothing in a silent extension tells them apart, and the update fixes both.

For one release (0.11), `said()` in `crates/extension/src/lib.rs` also read an `error` with no `code`
by its text: `site_not_allowed` when it started with the old sentence, `tab_gone` for a kept tab the
extension no longer had. That served an extension from 0.5 to 0.10 behind a host that started before
ssoxy was updated, never the store's 0.4.0, which is refused above. It was removed
([issue 217](https://github.com/felipecrs/ssoxy/issues/217)) once both stores served 0.12.1, so almost
no browser runs such a host. One started before the update, with an unpacked 0.5 to 0.10 extension
(which never updates itself), can still do so until the browser restarts or the extension updates.
The only effect is that an error with no `code` is a plain `failed`: that site gets no wait for the
Allow.

## Consequences

- A change to the messages is a field, or a `type`, or (rarely) a new `protocol`, and a reviewer
  can see which. The extension and `ssoxy` can each be updated first, because every mismatch ends
  in a message that says what to update, in the popup and in `ssoxy`'s own output.
- The extension's size doesn't grow: it gains `fail(code, text)` and one dispatcher, and loses no
  feature. No permission changes.
- `ssoxy web` with a browser whose extension is older than 0.11 says which browser to update,
  where it said "extension version unknown: 0.4.x or before" or, for a request the extension
  didn't know, "not a URL: undefined".
- A host the browser started before ssoxy was updated keeps answering in the old format until the
  browser reconnects it. `ssoxy` says "the ssoxy host ... older" for what it can't read, and works
  with what it can.
- Not measured: the store's 0.4.0 in a real browser. Its code was read at the `v0.4.0` tag and its
  messages were played to the host in `crates/ssoxy/tests/extension.rs`.
