# ADR 0053: Say when no cookie looks like a login

Status: accepted (2026-12-10). Comes from [#192](https://github.com/felipecrs/ssoxy/issues/192).
Builds on ADR 0038 (the `warnings` of the output contract) and ADR 0044 (notices and logs hold no
cookie values).

## Context

A site that serves guests answers a request with no session as a guest, with a 200. The reporter of
#192 signed in to a site with the `cookies` method, and `ssoxy cookies` listed `cf_country-region`,
`optimizelyEndUserId` and `optimizelySession` for the site and its two login hosts, with no login
cookie. `ssoxy run … curl '{url}/api/users/me'` answered `{"login":"guest","guest":true}` with a 200.
ssoxy said nothing: a 200 is a success, and the names don't say which of them keeps a login. The
reporter could not tell a sign-in that did not finish in the profile ssoxy reads from a site that
keeps its session where ssoxy can't.

ssoxy can't know that a 200 is a guest's, which takes the site's own API. It can know that the
cookies it sends are not the kind that hold a login.

## Decision

When the cookies ssoxy sends to a site hold none that looks like a login, it says so, once, in the
places where the user asked for the session:

| Where | How |
|-------|-----|
| `ssoxy cookies` | A warning: in `warnings` of the envelope with `--json`, and on stderr in text. No new field. |
| `ssoxy run` and `ssoxy mcp` | One line on stderr after "sending N cookie(s)", and after a re-read, unless `--quiet`. |
| An expired session's answer (`session_expired`) | The same sentence, appended to the message. The agent reads this one. |

The words are the same everywhere: the number of cookies and the site, no name, no value. They say
the site probably sees a guest, that a 200 can be a guest's answer, and what to check (the browser
and profile ssoxy reads), and that some sites keep their session where ssoxy can't read it.

### What looks like a login

A cookie does when it is not named in a `not` line of `crates/core/src/login_cookies.txt`, and
either a `login` line names it, or the user did (below), or it is `HttpOnly`. The file is data,
edited without touching code.

- `HttpOnly` is the shape. ADR 0006 and 0007 record that session cookies are `HttpOnly` almost
  everywhere, which is why page script can't be used to read them. Trackers set by a snippet are not:
  `optimizelySession`, `_hjSession_*`, `intercom-session-*` and `__stripe_sid` are script-set, and a
  rule on the word "session" in the name would call them logins.
- The `login` names catch the sessions that are not `HttpOnly`: `sessionid`, a token a page copies
  into a header (`argocd.token`, `token`, `jwt`), and `*_session`.
- The `not` names win over everything, flags included. Two kinds:
  - What a WAF, a bot manager or a load balancer sets, often `HttpOnly`: Cloudflare's (`__cf_bm`,
    `cf_clearance`, `_cfuvid`, ...), AWS's `AWSALB*` and `AWSELB*`, Akamai's (`ak_bmsc`, `bm_sz`,
    `bm_sv`, `bm_mi`, `_abck`) and Imperva's (`incap_ses_*`, `visid_incap_*`). Without them, every
    site behind one would have a login. The list rests on the names, and not on the flag: Cloudflare's
    [cookie page](https://developers.cloudflare.com/fundamentals/reference/policies-compliances/cloudflare-cookies/)
    lists `__cf_bm` and `cf_clearance` with `Secure; Partitioned` and not `HttpOnly`, while a third
    party read `__cf_bm` as `HttpOnly; Secure` on four sites
    ([2026-11-28](https://projects.halit.org/nest-cloudflare-turnstile/blog/cf-bm-cookie.html)), so
    the name decides either way. AWS's names are from its
    [sticky sessions page](https://docs.aws.amazon.com/elasticloadbalancing/latest/application/sticky-sessions.html),
    Akamai's from the cookie policies of two sites that run it (RIPE NCC, Finnair). Imperva's are from
    memory and were not checked against a page.
  - The session cookies a server starts for every visitor, signed in or not: `JSESSIONID`,
    `TCSESSIONID`, `PHPSESSID`, `connect.sid`, `ASP.NET_SessionId`, `_gitlab_session`,
    `laravel_session`. They are `HttpOnly` as often as not, and they say nothing about a login. They
    were in the `login` lines of the first version, and that was wrong: a guest has them.

It leans towards saying nothing: one cookie that fits is enough. A false note on a working setup
costs a line on every run; a missed one is the state before this ADR. That is also why a guest's
`HttpOnly` cookie with a name nobody listed (another vendor's bot cookie, a CSRF cookie set
`HttpOnly`) silences the note: the heuristic misses guests more often than it flags signed-in users.

### Teaching it a login

A site whose login has another name, set without `HttpOnly`, would get the note on every start. The
user names it: `--login-cookie NAME` (repeatable), or `login-cookie` on the site in the config file,
a list of names. A site's keys are its flags (ADR 0015), so this is one flag on the `Source` every
command that reads a session takes, and one key of a site, and it is in the schema. A name given
counts as a login, whatever its flags, unless the `not` lines name it: those are the cookies that
can't be one. The note says the flag and the key in its own words, so the way out is on the screen
where the question is.

### Where it says nothing

- With no cookie at all. That is the logged-out case, which already asks the user to log in.
- With `--quiet`, which shims and `request` use and which say nothing when a read works: the line at
  start and after a re-read are left out. The expired answer carries it either way, since it is
  shown only when the site refused.
- For the `capture` method, whose cookies come from a request's header, with no flags
  (`CookieSource::reports_flags`). The `HttpOnly` half of the rule would fail every one of them.
- For a site the user doesn't run through ssoxy: the check is in `cookies`, `run`, `mcp` and the
  answers of an expired session, which are all calls for a session. It is not in `web`, whose
  extension reads pages the browser loads, and not in `ssoxy request`'s success path.

## Evidence, and what is missing

- The rule gives the answer the reporter needed on the three names in #192 (none counts) and on the
  names the repo's recipes use for sessions (`grafana_session`, `argocd.token`, `JSESSIONID`,
  `TCSESSIONID`, `connect.sid`, `__Host-GCP_IAP_AUTH_TOKEN_*`): each counts, by name or by
  `HttpOnly`. The unit tests pin both lists.
- It was not measured on real cookie jars: not the rate of notes on working setups, and not the
  rate of misses. The issue lists names, not flags: whether `cf_country-region` is `HttpOnly` is
  unknown, and the rule needs it not to be. Running it against the reporter's profile is the test;
  the reporter offered one. What is checked is the cases above, by name, in unit tests.
- No site was contacted to write it. Reading a user's own cookie store for a corpus would have read
  their sessions, and a site's login would have meant using it.

## Consequences

- A new line for runs without a login-looking cookie, including a public site run through ssoxy by
  mistake, where it is true: the site sees a guest.
- A site that names its login oddly and sets it without `HttpOnly` gets the line while working.
  Adding its name to `login_cookies.txt` is a one-line fix, and the line says what to check.
- A working site with an odd login name and no `HttpOnly` gets the note until the user teaches it
  with `--login-cookie`. Guests' cookies from a vendor nobody listed silence it.
- `Upstream::anonymous` and `CookieSource::reports_flags` are the new seams. The first defaults to
  `None` and the second to `true`, so a method that does nothing gets today's behavior, except that
  `cookies` and `extension` get the check.
