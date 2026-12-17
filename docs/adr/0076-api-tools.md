# ADR 0076: API tools: a catalog entry that serves a service's own API as MCP tools

Status: accepted (2026-12-17). Comes from [#339](https://github.com/felipecrs/ssoxy/issues/339). Builds on
[ADR 0039](0039-catalog-format-and-naming-rules.md) (the catalog's vocabulary),
[ADR 0038](0038-one-output-contract.md) (names and failures of an answer),
[ADR 0044](0044-rotation-reader-and-events.md) (what the log may hold) and
[ADR 0060](0060-sign-requests-as-a-google-web-app.md) (the signed header, and no shipped key).

## Context

Some services have no MCP server an agent can use. Google Home's is limited to a paid plan
("At least one Home Premium Advanced subscription is required", 2026-12-16), others need an OAuth
client or an admin. Their web apps work in the user's browser, and ssoxy already holds that session.
Through `ssoxy request` an agent can call the web app's API by hand, with two problems:

- It needs the request's body, which for Google's `$rpc` endpoints is a positional array
  (`application/json+protobuf`) that no agent writes from memory.
- It gets the whole answer. Google Home's home graph holds the home's address, the linked users'
  e-mails and every device's local auth token (`local_auth_token`, field 28 of `Device` in the
  community's [`api.proto`](https://github.com/KapJI/ghome-foyer-api/blob/main/ghome_foyer_api/api.proto)).
  An agent that sees them can repeat them.

What exists: [recipes for other people's MCP servers](https://ssoxy.felipecrs.com/recipes/mcp-servers/)
(ssoxy runs them behind the session), `actions` (steps in a page, each run confirmed by the user) and
`ssoxy request` (one raw call). None serves a service's API as tools with only the fields it means to.

## Decision

**A catalog entry may declare `tools`: API tools.** The word "recipe" is taken by
`recipes/mcp-servers/`, so these are API tools in the docs and the schema (`tools`, `settings`,
`official`). An entry is one `.jsonc` file with no Rust, installed with `ssoxy web catalog add` like any
entry. Each tool is:

- `params`, by name (not `item`, nor `url` or `site`, which `ssoxy web mcp` writes into its log for any
  tool's arguments, ADR 0044), typed `string`, `integer`, `boolean` or `list` (of strings). A value is checked as
  an action's param is (ADR 0019): no control character, line separator or invisible character, not
  `.` or `..`, within its length.
- `request`: a URL, `GET` or `POST`, headers, a JSON `json` body and `sapisid_origin` when the app
  signs. `{name}` in the URL and the headers takes a param or a setting, percent-encoded in a URL, and
  may not be in the scheme or the host, so a value can't send the session elsewhere. The body is a
  template that `fill` completes: `{"at": "/0", "param": "ids"}` puts a param at a JSON Pointer
  (RFC 6901), and `{"at": "/0", "param": "ids", "each": ["{item}"]}` appends one element per item of
  a list param. That is what a positional body needs; nothing else did. Fills are made in order, and
  the load checks them the same way, on a sample value of each param's kind: a place that an earlier
  fill took away (`/0` made a string, then `/0/0`) refuses the file. At a call the same code runs and
  fails as `invalid_input` instead of panicking: a recipe is data, and the release build aborts on a
  panic, which would take every tool of the server down.
- `result`: `each` (a pointer to the answer's array, or none for one item) and `fields`. A field is
  a pointer, a list of pointers (the first with a value), or `{"each", "fields"}` for a list inside
  the item, which may carry `only` (a pointer and the values to keep): the elements it does not name are
  left out, counted in a warning, never read. **Only mapped fields come back.** A pointer that lands on an object or a list gives
  nothing and a warning, so a pointer that is a place too high can't carry a token with it. Strings
  are made one plain line and cut at 200 characters, as text read from a page is (ADR 0019).
- `access`: `read` (the default). `write` is refused when the file loads; see "Deferred". `read` is
  the file author's word: see "Unofficial, said where it is read".

The answer is `{ "<list>": [...], "<list>_total", "more", "warnings" }` (ADR 0038). A pointer to a list
the answer lacks gives an empty list **and a warning**, and items that have none of the mapped fields
are counted in one: an answer whose layout Google changed does not pass for an empty home.

**`ssoxy web mcp` serves them**, in the one server, named `<entry id>_<tool>`
(`google-home_list_devices`), so two services never clash, and a name that a built-in tool has is left
out with a line on stderr. Not one server per entry: an MCP host that wants a prefix per service gets
it from the name, and `ssoxy web mcp` stays the one thing to configure.

**A tool is served only when the user turned its entry on**: every host its tools call is in `allow` (the
config file, ADR 0040), and either every setting its tools put in an address or a header is set in
`web.settings`, or each of those hosts is listed in `allow` by its own name (`Allow::lists`). Allowing
the host is not enough alone: `*`, or `*.google.com`, which the Calendar recipes tell users to allow, covers
the host and says nothing about wanting these tools, and two tools cost about 2.5k characters of the list a
host reads on every turn. A user who runs `ssoxy allow add <host>` as the docs say named the host and gets
the tools, and a call says where the key goes; one who set the key has set the entry up. So the list stays
as short as what the user opted into, and the built-in catalog can carry any number of entries without
growing it. An entry the user added with `ssoxy web catalog add` that waits for either says so once on
stderr, with the command. The list is read when the server starts: allowing a host, or setting the key
when the host is not named, takes a restart of the server, which the docs say. (MCP's `tools/list_changed`
is the follow-up.)

**A call is `ssoxy request`**, started by `ssoxy web mcp` with the method and the browser it runs
with (`--method`, `--browser`, `--ask`, `--notify`; not `capture`, which `request` doesn't take). So
the session, the `allow` list, the extension's allow, the expired-session handling and the signature
are the ones `request` has, tested as it is, and the cookies stay in its proxy. The body goes in by
standard input, not as an argument, because it holds the agent's values. What the child prints is read
here and goes no further than the mapping. It stops reading at 16 MiB and kills the command, which
may be blocked on a full pipe, so a huge answer ends the call at once with that error. Its failures are
mapped to the codes of ADR 0038: `invalid_input` for a param or a missing setting, `site_not_allowed`
(checked here first, from the file as it is now), `needs_user` with `sign_in` when `request` says the
session expired, `rate_limited` with `retry_after_s` 60 for a 429, `http_status` for any other status of 400 or more (with
`retry_after_s` 60 for a 5xx, as `web/errors.md` says), `other` for the rest. A failure's message
never holds the answer, a setting's value or a query string. When `request` stops for the user (exit
1) the message is ssoxy's own, with the host: the command's words only pick one of three, because a
site can imitate the answer that makes it stop (ADR 0060), and what it printed would be the site's
text in the agent's error. For the other failures the command's own line is shown, with the settings
and query strings taken out of it.

Because a call reuses `request`, a setting that goes in a header is in the arguments of that child
(`-H`), which on Linux and macOS other local users can read (`ps`) for as long as the call takes, and in
its `SSOXY_REQUEST_SPEC` variable, which only the same user's processes can. A person who ran `request`
themselves would be in the same place. A setting in an address is percent-encoded there, and both forms
are what a failure's message is scrubbed of. The body is not in either (it goes by standard input).
`Prepared`, which holds the values, has no `Debug`. A call whose allow list can't be read fails with the
file's name and none of the parser's words, which quote the value they stopped on.

**Settings.** ADR 0060 says ssoxy ships no API key. An entry declares `settings` (a name, a title and
`about`: where to find it) and the user sets each once in the config file, `web.settings.<entry id>.<name>`.
It is read at each call, so a tool that failed for want of one works as soon as the file has it, with no
restart. A call without a required setting fails as `invalid_input` and says which setting, what it is,
where to find it and where to write it, and tells the agent that it is for the user: it does not look for
another value. The dashboard never draws `settings` (it is hidden like `env`: a setting may be a token).
The Google Home entry says where the web app's `key` is found today (DevTools' network tab, the
`X-Goog-Api-Key` of a request to `googlehomefoyer-pa.clients6.google.com`), and the docs page says that
[#290](https://github.com/felipecrs/ssoxy/issues/290) is about finding it without DevTools.

**Unofficial, said where it is read.** Every tool's description says that it uses the service's web app
API with the user's session and can change without notice, and links the entry's `official` route
(`url` and `note`) when there is one. The catalog page has an "API tools" table with the same. Google's
Home MCP is the official route for Google Home. An entry is retired when its official route opens
to everybody.

**`read` is a claim, so the host is told only what ssoxy knows.** MCP's `readOnlyHint` and
`destructiveHint` are what a host uses to skip a confirmation. For a Google `$rpc` API every call is a
`POST`, so the method can't tell a read from a write, and `access: read` is only what the author wrote.
Telling a host that a tool from a user's file only reads would be that author's word, passed on as
ssoxy's, and would defeat the confirmation of ADR 0019. So the hints are set (read only, not
destructive, idempotent) for an entry that ships with ssoxy and was reviewed, and left out for one that
comes from a user's file: the MCP default is the cautious one (it may change things). A user's file in
place of a built-in entry is a user's file. `ssoxy web catalog add` prints each tool (its method, address, what the agent chooses, what it
sends, and what the agent is told) before the file is saved, and says that `read` is the author's word.

**Logs.** `ssoxy web mcp` writes its usual `tool` line (the tool's name, the MCP client, the outcome and
the time). Nothing of the params, the URL, the settings or the answer is logged (ADR 0044): a test
checks the log against an invented key, id and token.

## Google Home's traits are an allowlist

`GetTraits` answers every trait of a device, and a trait's parameters are mapped generically (key and
value). A device can have traits that carry a camera's stream address, a network's name or a signed
address, and mapping all of them would hand those to the agent. The entry keeps only the traits whose
values it was written against and has recorded answers for: on and off, volume, media state and device
status (`only` on the `traits` list). A trait it does not know is left out and the answer says that some
were, with no name or value. A device that is more than the recipe knows shows less, not more. The names
are the community's (`home.platform.traits.*`); if the real answer names them otherwise, the state
comes back empty with that warning, and the entry needs the names fixed: it fails closed.

## Deferred: `access: write`

ADR 0019's confirmation is a plan that the user answers in a form of the host or ssoxy's dialog, bound
to a time-limited id, with a daily limit and an audit line per item. API tools have no items and no
plan, and a lighter yes/no for a write would promise less than the ADR does. So a `write` tool is
refused when the file loads, with the reason, and a Google Home control call is not in the recipe (none
is known). A write needs its own change: a plan with the request as the item.

## Evidence

Nothing here ran against a real Google Home session: the live check is the owner's. What was tested:

- The shipped Google Home entry against recorded answers whose values are invented (a device list and a
  state, laid out as the community's message definitions say): the mapped fields come out, and the
  invented token, e-mails and address that the answers hold are in no result, no error and no log.
- An answer whose layout moved gives a warning, not an empty home.
- The whole path through the real binary: `ssoxy web mcp` serves a user's recipe, and a call starts
  `ssoxy request` with the seeded session against a local server that records the request. The cookie, the
  key header and the body arrive, and ssoxy's own token does not.
- The load-time checks: a placeholder in a host, a `GET` with a body, a header `Cookie`, a pointer that
  isn't one, a `fill` that finds nothing in the template, a tool name over 52 characters, `write`, a param
  that goes nowhere, an `each` without `{item}`, a misspelt key inside a field, an address with an escape
  sequence, a line break or a bidirectional override in it.

The recipe was run by hand through `ssoxy request` on 2026-12-16 ([#339](https://github.com/felipecrs/ssoxy/issues/339)):
`GetHomeGraph` answered 200 with homes, rooms and devices, and `GetTraits` answered 200 for seven devices.
The mapping in the entry (`/1/6` for the devices, `/0/0` for the id, and so on) follows the community's
definitions of the same messages, with an array position of a field's number minus one. The layout of
`GetTraits`' request and of a `google.protobuf.Value` is the least certain: the entry reads a value either
as itself or as the message, and warns when it finds neither.

## Considered

- **One MCP server per entry** (`ssoxy mcp --recipe <id>`): a prefix per service for free, and a second
  command in every host's config, which has to be kept in step with the catalog. A name prefix gives the
  same.
- **The key in the entry.** It would reverse ADR 0060 for that key: ssoxy would redistribute a value
  Google ships to its own web app, and own its rotation. A setting costs the user one line, once.
- **Serving every entry's tools.** Two tools for Google Home today, more with each entry: every host
  would read them on every turn, used or not.
- **Sending the request in this process**, with the cookies read through the extension or the store. It
  would be faster than starting a process, and would re-implement what the proxy does: the allow list, the
  expiry and the sign-in handling, the signed header. A call that starts a process costs the start of
  `ssoxy request` (a read of the session) on top of the request, a second or so, which is the price of
  not forking that code.
- **Other mapping forms** (templates, JSONata, a script): a language to learn and to bound. Pointers and
  one nesting do what a positional answer needs, and a recipe can't compute.

## Consequences

- A service with no usable MCP server gets one by one `.jsonc` file. `ssoxy web catalog add` checks the
  file, shows the hosts its tools call and asks; `ssoxy web catalog list` shows it loaded. `ssoxy web
  catalog check` does not run API tools: it is for searches, it loads pages, and a tool reads the user's
  account, so running one is the user's call through `ssoxy web mcp`. What a recipe's author checks offline
  is the mapping, against an answer recorded with invented values, as a test of this repository does for
  every built-in entry (every mapped field must be in some item of its recorded answer). The catalog
  page lists the built-in ones.
- Each call starts a process. It is not for a loop of hundreds of calls; each tool returns a list in one.
- The `request` machinery stays the one place a session is used. A fix to it fixes the tools.
- These entries break when the service changes its layout. The warnings of an answer are how a user and
  an agent find out. A maintainer finds out by a live call through `ssoxy web mcp` with their own
  session, which no test of this repository does.

## Limits, and what is read how

Found in the reviews of the first version, and settled after it:

- **Calls and results are bounded.** At most four calls are in flight at once (`CALLS_AT_ONCE`); the
  others wait their turn, and a call cancelled while it waits gives nothing up. Each call is a process
  and holds up to 16 MiB of answer, and a `Value` several times that. A result is cut at 64 KiB
  (`RESULT_BYTES`): each item is written as JSON, and the first that would take the items past the
  cap, and every one after it, is left out, so `more` is true, a warning says so, and no item is half
  of one. The cap is on the array as written, to the byte. If the first item alone is over it the call
  fails and says so, which is a recipe that maps too much, and not a short list. An item is built
  whole before it is measured, so a recipe is refused when an item could hold over 8192 values (every
  list at its most): Google Home's largest is 5051, and what is built over the cap is one item. That
  bounds how many values, not how big each is, and a field's name is the key of every value under it,
  so a name is at most 64 characters (`KEY_MAX`, for a param, a setting, a field, the list and a
  header; the longest in a recipe is 10, and a header's 14). Without it a file under the 256 KiB
  limit could give one field a name of 200 KiB inside two lists in lists, which is 2500 values of it
  (50 × 50, `NESTED_MAX`), an item of about 0.5 GB. Measured with that file (a debug build,
  `map::result` on an answer with 2500 values, 2026-12-17), the call peaked at 1.3 GB, because the
  item is written out once to be measured. A refusal quotes a name cut at 64 characters, with its
  invisible ones spelt out.

  The numbers come from what Google Home needs: 200 devices listed (the most `list_devices` keeps)
  come to about 35 KiB and the state of 20 devices (the most `get_device_state` takes) with every
  trait the entry keeps, about 15 KiB, so 64 KiB is nearly twice the first, and a test builds both.
  It is also what an agent's context can take with room left. A body is bounded as well: the
  template, plus for each `fill` a value of the most characters for each of the most items (`each`
  copies included), at most 64 KiB, checked when the file loads.
- **`Field` is read by hand.** As an untagged enum its unknown keys are invisible to the check that
  warns of them, so a misspelt `only` was dropped and every element came through. A key the format
  doesn't know inside a field is now an error when the file loads, and so is a field that is none of
  a pointer, a list of pointers or an object.
- **The body goes in beside the readers.** The command's output readers start before the body is
  written, and the body is written concurrently: a command that fills stderr before it reads, or stops
  without reading (a broken pipe, with its reason on stderr), no longer leaves the call waiting on a
  pipe nobody empties.
- **A stop for the user is told by the line the command begins it with**, not by a word in it.
  `request` exits 1 for the allow list's refusal, an expired session and the extension's per-site
  refusal, so the exit code can't tell them apart. The markers are constants that the code that
  prints a stop and the code that reads it share: an expired session is a line that starts with
  `ssoxy: the session for ` (`expiry::EXPIRED_PREFIX`, which the proxy's messages are written with;
  sign in, read first); the allow list's refusal is `<host> is not in `allow` in <file>`
  (`allow::NOT_IN_ALLOW`, whose fix is `ssoxy allow add`) and the extension's is `the user hasn't
  allowed the site in the ssoxy extension` (`failure::EXTENSION_REFUSED`, a click in the browser),
  both made by `Failure::report`. `exit_as` prints that as `ssoxy: <text>`, and a call that waited for
  the user puts what it waited for in front: an attended call on a desktop waits 5 minutes for the
  click, and then says `ssoxy: the user didn't allow a.test in the extension within 5 minutes: the
  user hasn't allowed the site in the ssoxy extension. ...`. So a marker counts when it begins a
  `: `-separated part of a line that begins with `ssoxy: `, and a test builds both forms with the
  real producers. The last two are `site_not_allowed`, as everywhere else in ssoxy. A word in the
  middle of a part picks nothing; what is left is `needs_user` with the reason `sign_in` (`consent`
  is a site's cookie banner, which this isn't), and its remedy names the extension too. What follows
  a `: ` in a `ssoxy: ` line is ssoxy's own text, because the only words of a site that reach
  `request`'s stderr are an imitation of its expired-session answer, which begins with the prefix
  that is read first and so can only say what it says, and a status that is printed as a number.
- **What the person who adds a file reads is safe to read.** `catalog add` shows the address as
  written, the params with their titles, the settings sent with the words the agent is told if one
  is missing (the titles and descriptions: the fields of the result reach the agent as names, and
  the static headers and body not at all), the tool's title and description, the entry's name and
  the official route. An address (`url`), a header value, `sapisid_origin` and `official.url` are
  refused when the file loads if they are over 2048 characters, as are more than 32 params in a tool,
  and if they hold a control or invisible character (a line or paragraph separator included):
  `Url::parse` drops a tab or a line break and escapes the other controls without a word, so the
  check on the parsed address would not see them. A header's name, which the listing shows beside
  the param it carries, is at most 64 characters too. These caps bound each name and each value, so
  that one can't be 250 KiB wide, and not each line: nothing caps how many headers or settings a
  file has, so a line that lists them (the headers a param goes in, the settings sent) is as long as
  the file allows, which is 256 KiB (`MAX_FILE`, checked when a file is added). Nor do they bound the
  listing: it has a block for every tool of a file of that size, and all of them are shown, because
  what the person decides on is everything the file would do. Whatever the disclosure prints from
  the file is also written with those characters spelt out, so a file that got past loading still
  can't erase or forge a line of what the person decides on.
- **The name limit** is 52 for `<entry id>_<tool>`: hosts refuse a tool name over 64, and the one they
  build is `mcp__<server>__<name>`, 12 characters for a server called `ssoxy`. A server with a longer
  name takes more of the 52.
- **A recipe that sends nothing it was asked is refused.** A param that no address, header or `fill`
  uses, and an `each` with no `{item}`, would make a tool that answers the same whatever it is asked.
- **A config that can't be read is said**, with its path and nothing of its content, and is not taken
  for "setting not set".
- **`list_devices` is cut at 200 devices** (`max`), which `more: true` says; the home graph has no
  paging, so there is no offset to add, and the tool's description says so. The format has no natural
  place for one: the whole graph is one answer.

## Deferred

Found in review and left for later: no progress report for a long call; a 404 is `http_status` with
no more said; the error of a bad field doesn't name the tool and the field it is in; the wait for one
of the four places is outside the call's five minutes; helpers that `actions/recipe.rs` and this
module share are written twice (`body::plain`, `body::fill`, the refused headers).
