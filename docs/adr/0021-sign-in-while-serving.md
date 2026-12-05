# ADR 0021: Sign in while ssoxy-webtools serves an MCP host

Status: accepted (2026-12-04).

## Context

ssoxy-webtools loads pages in ssoxy's own profile of the browser, headless (ADR 0017). When a site
shows that profile a sign-in wall, a captcha or a consent page, the tool's error told the agent to
have the user run `ssoxy-webtools login https://<site>`. That can't work while the MCP server runs:
its headless browser holds the profile, so `login`'s browser exits at once with code 21
(`RESULT_CODE_PROFILE_IN_USE`), and the user has to find and stop the server in their host first.
Chrome's own lock names no process on Windows, so `login` couldn't even say which program held it.

MCP 2025-11-25 added URL-mode elicitation for this kind of out-of-band step
([client/elicitation](https://modelcontextprotocol.io/specification/2025-11-25/client/elicitation)):
a server that can't go on answers `URLElicitationRequiredError` (`-32042`) with a URL and an
`elicitationId`; the host shows the URL and opens it with the user's consent, and the server sends
`notifications/elicitation/complete` with the same id once the step is done, after which the host
may retry. `mcp` already does this for remote servers (ADR 0014). The URL can't be the site's own
page: the host opens it in the user's default browser, not in ssoxy's profile.

The [draft spec](https://modelcontextprotocol.io/specification/draft/client/elicitation) moves
elicitation into an `InputRequiredResult` and removes the completion notification
([commit 0b7f2e4](https://github.com/modelcontextprotocol/modelcontextprotocol/commit/0b7f2e4c50fc66ea11cdc9f22c81af0f0c426f35)):
the client learns the outcome by retrying, and the server may block that retry until the step is
done. URL mode stays.

## Decision

### `login` names the server

The headless browser, when it runs on ssoxy's own profile (not a temporary one), writes the
server's process id into `<profile>.pid` beside the profile folder, and removes it when that
browser quits. `ssoxy-devtools`' `login_at` reports exit 21 as a typed `ProfileInUse` error. With
that error and a pid in the file, `ssoxy-webtools login` says: "ssoxy-webtools is running (pid N)
and holds its profile: stop it in your MCP host, then run login again", and that the server's own
tools open a window of the profile when a site needs the user. Without a pid, or with the pid of
a process that is gone (a server killed before it let the profile go), Chrome's reason stands.

### The server opens its own window

`Browse::sign_in(url, marks)` shows ssoxy's profile in a window, on the same profile, with no second
process on it and no restart of the server:

1. It takes the profile whole: page loads in ssoxy's profile share a `tokio::sync::RwLock`, the
   window takes it for writing. Loads in flight finish first; loads that come later wait, and tell
   a host that asked for progress what they wait for. Loads in the user's own browser don't wait:
   a load takes the profile before a tab, so loads waiting for a window hold no tab. The cost: a
   load that has the profile and waits for a tab counts as in flight, so the window also waits for
   loads queued behind the user's browser, such as an Allow dialog that holds every tab. Their
   timeouts bound that wait.
2. It quits the headless browser (`Browser.close`, so it saves the profile) and starts the same
   browser on the same profile with a window, over the DevTools pipe. Under `SSOXY_NO_OPEN` (tests,
   CI and `mise` tasks) it starts it headless instead: everything else runs the same.
3. It opens one tab at the page the tool call asked for, closes the window's other tabs, and
   brings it to the front.
4. Every second it looks at that tab, as `--show-challenges` looks at a tab in the user's browser:
   address, title, status and the catalog's marks of captcha, sign-in and consent pages.
5. It is done when the page needed the user (a mark matched) and then shows a page of the site
   asked for (same host, `readyState` complete) that no mark matches. A page that never
   needed the user doesn't end it: a captcha that only the headless browser gets would otherwise
   flash a window and send the agent back into the same wall.
6. It also ends when the user closes the tab or the browser, and after 10 minutes
   (`SIGN_IN_WITHIN`, twice the 5 minutes a tab in the user's browser gets: a sign-in can need a
   code from a phone).
7. It quits that browser the same way (cookies saved) and lets the profile go. The next load starts
   it headless again.

The window opens the page the call asked for, not the sign-in page the site sent it to: the site's
own redirect leads the user there and back, and a sign-in URL can carry one-time tokens.

One window per site at a time: a second request for an open one joins it, and its end completes
every elicitation that waits on it. Windows at two sites take turns, since each needs the whole
profile: the second opens once the first ends, and the agent, the user and the page hear which
window comes first. One tool call offers one window, for the first such page it met; a call that
met two sites gets the second's on its retry.

### When a window is offered

Only for a page in ssoxy's own profile that the user can answer (a captcha, a sign-in or a consent
page) on a host that loads with the user's session. A page in a private context (a host outside the
catalog and `webtools.allow`) is left out: the window's sign-in would land in the profile, not in
the context the page loads in. A page in the user's own browser keeps its tab for them as before.

Only when the call has nothing to show for it: a single page, a search whose engines all failed, a
product search where no store answered. When other stores answered, their products come back, and
the notice tells the agent to call the tool again for that site alone, which then gets the window.
This keeps an answer from being traded for a question the host may cancel: ADR 0014 measured
`claude -p` without an elicitation hook cancelling a URL elicitation, and the model got only "URL
elicitation was canceled by the user".

`tools` collects these pages in a task-local while a server's tool call runs. From the shell,
nothing collects them, and the failure's `user` adds the `ssoxy-webtools login` advice, which
works there.

### How the server asks

- **A host that declares `elicitation.url`**: the tool call fails with `-32042`, one URL
  elicitation, a fresh random `elicitationId` and the URL of ssoxy's page, with a message that
  names the site and what it showed. Opening the page opens the window. When the window ends, for
  any reason, the server sends `notifications/elicitation/complete` with that id, so the host can
  retry: the retry's own answer says whether the user got through. While a site's link is
  unopened, another call for that site gets no second `-32042`: its failure says the user was asked
  for another call, and to call again once they're through. A call while the window is open or
  waiting is told so.
- **A host with form elicitation only**: ssoxy asks first, "<site> showed a sign-in page to
  ssoxy's browser, which runs without a window. Open it in a window so you can sign in to <site>?",
  as an empty form the user accepts or declines. On a yes the window opens, and the tool's failure
  keeps its `code` (`sign_in`, `captcha` or `consent`); its `agent` says "A window of ssoxy's
  browser is open on the user's desktop at <site>: ask them to sign in there … then call this tool
  again", its `user` says "sign in at <site> in the window of ssoxy's browser on your desktop", and
  it drops `retry_after_s`: the window is the way now. A product search where every store failed
  still answers with each store's failure: the failures at that site get the same `agent` and
  `user`, and its `notice` says it too. On a no (a decline or a cancel) no window opens, ssoxy
  doesn't ask about that site for 10 minutes, and the agent hears how long that lasts and to use
  another source or have the user sign in in their own browser: an agent that retries in a loop
  must not keep asking. No answer at all (the host's 5-minute timeout, a host that went away) is
  not a no: nothing opens, the agent hears that no answer came, and the next call asks again.
  Calls waiting on the question tell the host they wait, as progress, when it asked for that.
- **A host that can't ask at all**, or a proxy that passes neither capability on: no window. The
  failure's `user` carries a link to ssoxy's page, made for that failure alone ("open
  http://127.0.0.1:<port>/sign-in/<secret> to have ssoxy show its browser in a window at <site>
  …"), and its `agent` says to give the user the link and not to open it itself. Opening it opens
  the window as a URL elicitation's page does, with no host to notify when it ends. `login` is no
  answer here: the server holds the profile.

No window opens unasked: a test `fetch` opened one on the owner's desktop without warning, and
parallel or background agents could open more. A call the host cancelled asks nothing. Calls that need the same site while its question is
out wait for that one answer; a call for a site whose window is open or waiting joins it without a
question. So a site gets one question and one window however many calls need it.

The 2026-07-28 shape (`InputRequiredResult`) is not implemented: the rmcp release in use (3.12.1)
negotiates 2025-11-25 over stdio with today's hosts, and the draft removed the notification this
design relies on. A host that sends no `initialize`, and so no capabilities, gets the link.

### The page

The page lives on `127.0.0.1`, on a port the OS picks when the first elicitation needs it, served
by the MCP server process itself. A request opens the window only if all of these hold:

- `Host` is `127.0.0.1:<port>`: a DNS-rebinding page reaches the port under its own name.
- The other end of the connection is a program of the user who runs the server
  (`ssoxy_core::serve::peer::same_user`, as `serve` checks, off the async threads): every local
  user can reach 127.0.0.1, and on Linux they can read the URL off the browser's command line.
- The path holds the elicitation's secret: 256 random bits (core's `random_secret`), compared in
  constant time, and different from its `elicitationId`.
- The secret is younger than 10 minutes and unused: it opens one window, once. Opening it again
  shows that the window was opened. A secret comes in a `-32042` elicitation or, for a host that
  can't ask, in the failure's `user`. The agent reads that one too, and an agent with a shell could
  open it: it would get the window the user was about to be asked to open, at the site that just
  needed them. The agent is told not to.

A refused request opens nothing and consumes nothing. Every page is static text: no script, no
form, `Content-Security-Policy: default-src 'none'`, `frame-ancestors 'none'`, `no-store`,
`Referrer-Policy: no-referrer`. A GET opens the window, without a button: the host already asked
the user before opening the URL (the spec makes clients get consent first), and the secret and
owner checks keep everything else out. `Sec-Fetch-Site` decides nothing: a host that runs in a
browser, as MCP Inspector does, sends `cross-site`, and a web page can't know the secret. A
program of the same user can still open a page it learned the secret of: it gets a window of
ssoxy's browser at a site that asked for the user a moment ago, nothing it couldn't do by starting
the browser itself.

### `webtools.allow`, from the host

When a host outside the catalog and `webtools.allow` sends ssoxy's private context to a sign-in
page, a consent page or a captcha (the cases where the user's session or browser could change the
answer; reddit.com shows a private context a reCAPTCHA) and the host has form elicitation, ssoxy
asks the user: "Let <host> load with your session? Allow once / Always allow / No".

- Allow once: the tool call loads the page again with the session; nothing is written.
- Always: ssoxy appends the host to `webtools.allow` in the config file through core's CST editor
  (`settings::update`, ADR 0015), under the config lock, so comments and layout stay and a file
  that would fail `check_allow` isn't written. The running server uses the new list at once.
- No, decline, cancel or a timeout: the error says the user chose not to, and ssoxy doesn't ask
  about that host again until it restarts.

The answer comes only from the host's form. No tool takes an argument that grants a host, and
without form elicitation the error still tells the agent to ask the user, who edits the file.

## Alternatives

- **The plain `login` window (no DevTools pipe) from the server**: the site would see a browser
  without `navigator.webdriver`, but ssoxy couldn't tell when the user got through, only when they
  closed the window. Kept for `login`; the server's window uses the pipe, so it is marked as
  automated as its headless browser is.
- **A second profile for the window, copied back**: two copies of a profile can't be merged, and a
  copy of the cookie store is what this design avoids.
- **In-band `elicitation/create` (URL mode) during the call, waiting for the user**: the call would
  hold for up to 10 minutes, past most hosts' request timeouts (the TypeScript SDK's default is 60
  s), and a host without a hook cancels it anyway. `-32042` plus the completion notification is
  what the spec sets out for "retry after the step".
- **A button on the page instead of a GET**: it protects against a host that prefetches the URL,
  which the spec forbids, at the cost of a second click.
- **The window at once, with a desktop notification, for hosts without URL mode** (this ADR's
  first version): no extra question, but a window the user didn't ask for, while they work in
  something else, and one per site for every agent that runs in parallel.
- **`ssoxy-webtools login` advice for hosts that can't ask**: `login` can't open the profile the
  server holds, so the user would have to stop the server first.

## Consequences

- The user signs in, passes a check or answers a consent page in ssoxy's profile without leaving
  their agent: the host's link, their yes to its question, or a link the agent passes on, and the
  retry works on the same server process.
- The window's browser is automated (`--remote-debugging-pipe`), like the headless one. A site
  that refuses automated browsers outright refuses the window too.
- A captcha's clearance cookie may be bound to the user agent, and headless Chrome sends
  `HeadlessChrome`: passing a check in the window may not carry over to the headless loads. The
  error then comes back the same; the user has to close the window for it to end.
- While a window is open, every load in ssoxy's profile waits, up to 10 minutes. A host's own
  request timeout may end such a call first.
- If the server stops while a window is open, its browser is killed, not closed: what the user did
  there since the last save may be lost.
- The page is served for the life of the server process, on one loopback port.

## Verification

Unit and in-process tests (no browser): the server's error leaves out `login` and the CLI's keeps
it; a page in a private context or the user's browser gets no window; a window lets the next call
in; the three answers to the allow question, and that "No" isn't asked twice; the MCP server over
an in-memory stdio as a host with URL elicitation (`-32042`; the page refusing another `Host`, a
guessed secret and an expired one (410) without opening a window; a host in a browser opening it;
one window for two visits, and for two elicitations, each of which hears it end; a retry that gets
in), as a host with forms only (no window while it asks; on a yes, one window and each store's
failure and the notice saying it is open; on a no, no window and no second question) and as a host
that can't ask (a link in `user`, no window until the link is opened, then one). The desk: five
parallel calls for one site get one question and one window (with the question not shared, the
test sees five), a no holds for 10 minutes, a window at a second site says it waits for the first,
and a peer that isn't the user's is refused. A captcha in the private context gets the allow
question. Loads waiting
for a window hold no tab, so the user's browser keeps its tabs (that test fails with the old order).
`login` names a running server only.

Real headless Chrome (`crates/webtools/tests/browser.rs`, run in CI with `SSOXY_REQUIRE_BROWSER`):
the window on the server's own profile ends once a lab sign-in page lets it through, a load started
meanwhile waits for it (over 2 s) and then has the profile's earlier cookie, the next headless load
is signed in, and the pid file names the process while its browser runs and is gone after.
Without the lock, the concurrent load runs during the window and the test fails.

Not tested: the visible window itself (tests and CI run under `SSOXY_NO_OPEN`, which starts it
headless), a real site, and a real MCP host or mcpproxy against ssoxy-webtools' `-32042`.
