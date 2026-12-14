---
title: "JetBrains YouTrack REST API"
description: "A browser session did not reach YouTrack's REST API as a signed-in user in the one report so far: what was seen, what YouTrack's docs say about guests and tokens, and what to use instead. Not a tested recipe."
---

This page is not a working recipe. It records what one user found when they tried ssoxy's browser
session on the YouTrack REST API of `https://youtrack.jetbrains.com`, which signs in through
JetBrains Hub, and what JetBrains' own docs say. Nobody has made a signed-in call there through
ssoxy yet, and ssoxy was not run against that site to write this page.

## What was seen

[felipecrs/ssoxy#192](https://github.com/felipecrs/ssoxy/issues/192), ssoxy 0.10.0, macOS, the
`cookies` method, Chrome with one profile, signed in to YouTrack in that profile, then Chrome
quit and reopened:

- `ssoxy cookies` for `https://youtrack.jetbrains.com`, `https://hub.jetbrains.com` and
  `https://account.jetbrains.com` each listed only `cf_country-region`, `optimizelyEndUserId` and
  `optimizelySession`. No login cookie.
- `curl`, run through `ssoxy run` for `https://youtrack.jetbrains.com`, asked for
  `/api/users/me?fields=login,guest` and got `{"login":"guest","guest":true}` with HTTP 200: the
  request went through, as a guest.

The reporter could not tell whether the sign-in had not finished in that profile, or whether
YouTrack and Hub keep the session somewhere ssoxy does not read. That is still open.

## What YouTrack's docs say

- A REST request with no `Authorization` header is made as the guest user
  ([request headers](https://www.jetbrains.com/help/youtrack/devportal/yt-api-headers.html)). So the
  `guest` answer above is what a request with no credential gets, whatever else it carried.
- Two ways to authorize an external client are documented: a permanent token, which JetBrains
  recommends, and OAuth 2.0 ([Log in to YouTrack](https://www.jetbrains.com/help/youtrack/devportal/api-log-in-to-youtrack.html)).
  A browser session cookie is not among them. Whether YouTrack accepts one on `/api` is not
  something these docs or the report settle.
- With an external Hub, which the report's sign-in suggests, a permanent token is created in your
  Hub profile ([Manage permanent tokens](https://www.jetbrains.com/help/youtrack/devportal/Manage-Permanent-Token.html)).

## What to use

A permanent token needs no ssoxy. Create one as the docs above say, keep it in an environment
variable your shell holds, and send it as a bearer token. The header goes to curl on its standard
input (`-H @-`), so the token isn't in curl's arguments, which other users of the machine can read (sh, bash or zsh; PowerShell has no `printf`):

```sh
printf 'Authorization: Bearer %s\n' "$YOUTRACK_TOKEN" |
  curl -s -H @- -H 'Accept: application/json' \
  'https://youtrack.jetbrains.com/api/users/me?fields=login,guest'
```

`"guest":false` means YouTrack saw you. JetBrains also publishes a
[YouTrack CLI](https://github.com/JetBrains/youtrack-cli) that signs in through the browser with
OAuth; its docs are on its repository, and it was not tried with ssoxy.

## What ssoxy tells you now

ssoxy can't know that a 200 is a guest's answer, but it can see when the cookies it would send hold
nothing that looks like a login. `ssoxy cookies https://youtrack.jetbrains.com` then prints a warning
([When no cookie looks like a login](/reference/browsers/#when-no-cookie-looks-like-a-login)). It
says that the site probably sees a guest, and that either the browser and profile ssoxy reads are not
the ones you signed in with, or the site keeps its session where ssoxy can't read it. If one of the
cookies is your login after all, `--login-cookie NAME` stops it.

## A check that would settle it

If you use YouTrack in a browser, this tells whether the session has a cookie ssoxy could send.
Post the answers marked **Send** on [felipecrs/ssoxy#192](https://github.com/felipecrs/ssoxy/issues/192);
none of them includes a cookie value.

1. Allow the site once, so ssoxy may read your session there: `ssoxy allow add youtrack.jetbrains.com`
   ([why](/guides/connect-a-tool/)). With the `extension` method, allow it in the extension's popup
   as well. Then run `ssoxy cookies https://youtrack.jetbrains.com --method cookies --browser chrome`, with
   your own browser's name in place of `chrome`. **Send**: whether it printed the warning, and the names it listed.
2. In the browser's developer tools, open Application (Storage in Firefox), Cookies, and look at
   `youtrack.jetbrains.com`, `hub.jetbrains.com` and `account.jetbrains.com`. **Send**: for each
   cookie, its name and whether its HttpOnly and Secure columns are ticked, not its value. A login
   cookie that is there but that ssoxy didn't list means ssoxy's read is the problem. A login cookie
   that is not there means the site keeps the session elsewhere.
3. Only then, make the `/api/users/me` request above through `ssoxy request` (it is `curl` for a
   site, see [Make one request](/guides/request/)). **Send**: the `login` and `guest` fields of the
   answer.
