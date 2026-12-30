---
title: Supported browsers
description: Which browsers each method reads or drives, on Linux, macOS and Windows, and the limits of each.
sidebar:
  order: 3
---

The extension method reads the Chromium-based browser it runs in: Chrome, Edge, Brave, Brave Origin
and Chromium. The cookies method also reads Firefox. The capture method drives a Chromium-based
browser's window.

## Brave and Brave Origin

Brave Origin comes in two forms. Upgraded in place from Brave, it is the same install as before
and ssoxy sees Brave: `--browser brave` is right. The standalone Brave Origin is another app that
installs beside Brave, with an install folder, user data folder, app bundle and launcher of its own,
so ssoxy treats it as another browser: `--browser brave-origin`. Both run as `brave.exe` on
Windows, and the extension in each says it is in "brave", so the host tells them apart by the
program that started it
([ADR 0083](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0083-brave-origin.md)). ssoxy
looks for the stable channel of the standalone Brave Origin, as it does for Brave.

A Brave Origin that was set up before this, with `--browser brave` or `"browser": "brave"`, now
reads "not connected in Brave": the extension in it is known as `brave-origin`, so change the name.

## The cookies method

ssoxy reads the cookie store with [`rookie-cookies`](https://github.com/teng-lin/rookie-cookies).

| Browser  | Linux | macOS | Windows |
|----------|:-----:|:-----:|:-------:|
| Chrome   | yes   | yes¹  | no³     |
| Edge     | yes   | yes¹  | no³     |
| Brave    | yes   | yes¹  | only closed² |
| Brave Origin | yes⁵ | yes¹ ⁵ | only closed² |
| Chromium | yes   | yes¹  | only closed² |
| Vivaldi  | yes   | yes¹  | only closed² |
| Firefox  | yes⁴  | yes⁴  | yes⁴    |

¹ macOS asks for your login password to let `security` use the browser's key in the login Keychain,
the key that also protects its saved passwords and card numbers. The dialog names only `security`,
so it looks the same when another program asks. Allow covers one read, so macOS asks again on the
next. Always Allow lasts across ssoxy updates, but it also lets any process running as you read
that key without asking (see
[macOS Keychain prompts](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#macos-keychain-prompts)).

² On Windows, a running Chromium browser keeps its cookie database locked, so ssoxy can only read
it while that browser is closed. ssoxy stops with an error saying so, also when another profile
reads fine and has cookies for the site: the session may be in the locked one (see
[Profiles](#profiles)). Closing the browser also deletes session-only cookies unless it is set to
continue where you left off, so use the site's "remember me" option if it has one.

³ Chrome 127 and later, and Edge, encrypt cookies on Windows with App-Bound Encryption ("v20").
Reading them means injecting code into a browser to ask its elevation service for the key, which is
what infostealers do, so ssoxy doesn't. Use the extension method for them.

⁴ Firefox keeps its cookies unencrypted, so ssoxy reads them with no key and no prompt, while
Firefox runs, on every OS (see [Firefox](#firefox)).

⁵ Brave Origin's cookies are read through the same code as Brave's, with the one difference that
it finds Brave Origin's profile folder. On Windows that was run, on a profile made for the purpose:
a cookie set in Brave Origin 159 came back decrypted. On macOS and Linux it is the key of Brave's
Keychain or keyring item, which brave-core gives Brave Origin too, read from the source and not
run.

When the cookies method finds no session, it lists every profile it checked and what went wrong
with each on stderr. Run `ssoxy cookies <url> --method cookies --browser <browser>` to see that list
without starting anything.

### Profiles

Without `--profile`, ssoxy reads every profile of the browser and needs exactly one with cookies for
the site. It also stops when another profile that has none could not be read, such as one whose
cookie database is locked or denied, or whose rows won't decrypt, since the session you are signed
in with may be in that one. The error lists the profile that has cookies and each one it could not
read. It does not take the profile that reads fine, which could be an old session or another
account.

The first line of the error says what to do, and has no path, since a notification and an answer to
a tool show only that line. For a Chromium browser on Windows with a database the running browser
holds locked, it is to quit the browser. Otherwise it is to pick the profile with `--profile`, which
reads only that one, or to use `--method extension`. Firefox keeps no lock, so it always says the
second. The lines under the first have each profile and what went wrong with it.

A browser folder ssoxy could not list, beside one it read (Chrome Beta's beside Chrome's), does not
stop a read that worked, for it may be a stale folder, or one that belongs to another user.
`ssoxy cookies` and `ssoxy run` say so in a note, since the session you meant could be in it, and
`--quiet` hides the one `ssoxy run` prints at start. `--method extension` reads the browser profile
that has the ssoxy extension. If nothing was found anywhere else, the error carries the same note on
a line under its first.

### When the OS blocks the read

macOS lets an app read another app's data, such as Chrome's profile folder, only after you allow
it. It asks about the app that runs ssoxy (Terminal, your editor, your agent's host), not about
ssoxy, so the same ssoxy reads Chrome from one app and fails from another. Where macOS shows no
dialog, it denies the read without a word. Older versions of ssoxy then printed `local_state_invalid`
and `no chrome profile was found`, which reads like a broken or missing Chrome. Now it says that the
OS denied the read, for every browser and on every OS, and also when `--profile` names a profile in
the folder the OS hid:

```text
ssoxy: could not read the chrome cookies for app.example.org: macOS is blocking Terminal from reading Chrome's files. ...
```

The app it names is the one macOS holds responsible for ssoxy, which is not always the program that
started it: a helper app inside another one has a grant of its own, and a program in no app, such as
`sshd-keygen-wrapper`, goes by its own name. Where macOS doesn't say, the message says "the app
that runs ssoxy".

Either of these fixes it:

- Allow the read. In System Settings > Privacy & Security > Files & Folders, find that app and turn
  on the browser's toggle under it ("Google Chrome.app" for Chrome), then quit and reopen the app.
  Full Disk Access isn't needed. If the toggle was already on and reads still
  fail, macOS kept the grant for an older build of that app, as happens to an app that rebuilds
  itself on each update. Reset it with `sudo tccutil reset SystemPolicyAppDataDetailed <bundle id>`,
  run ssoxy once so macOS records the denial again, and turn the toggle back on.
- Use the [extension method](/getting-started/extension/). It gets the cookies from the browser
  and never opens its files, so macOS has nothing to ask.

On Linux and Windows the message names the same cause with no pane to open: another user's folder,
or a sandbox or security software that stops the read. The macOS symptom was seen on macOS 27.2.1
with ssoxy 0.12.5 ([issue 325](https://github.com/felipecrs/ssoxy/issues/325)).

### When no cookie looks like a login

A site that serves guests answers a request with no session as a guest, with a `200`, so a read
that found only trackers looks like a working one. When the cookies ssoxy sends to a site hold none
that looks like a login, `ssoxy cookies` and `ssoxy run` say so, and so does the answer for an
expired session, with the number of cookies and never their names or values:

```text
ssoxy: None of the 3 cookie(s) ssoxy sends to https://app.example.org looks like a login, so the
site probably sees a guest (a 200 can be a guest's answer). If you are signed in there, check that
ssoxy reads the browser and profile you signed in with (--browser, --profile): some sites keep
their session where ssoxy can't read it. If one of the cookies is your login, name it with
--login-cookie NAME, or `login-cookie` on the site in the config file, and ssoxy stops saying this
```

With `--json`, `ssoxy cookies` has it in `warnings`. A cookie looks like a login when its name is
one of the usual ones for a session or a token (`sessionid`, `grafana_session`, `argocd.token`,
...), or when it is `HttpOnly`, which is how frameworks set a session cookie so that page script
can't read it. Some names never count, whatever their flags: the cookies a web application firewall,
a bot manager or a load balancer sets (Cloudflare's, AWS's `AWSALB`, Akamai's, Imperva's), and the
session cookies that servers start for every visitor, signed in or not (`JSESSIONID`, `PHPSESSID`,
`connect.sid`). The names are in
[`login_cookies.txt`](https://github.com/felipecrs/ssoxy/blob/master/crates/core/src/login_cookies.txt),
and `login-cookie` adds yours.

It is a guess from names and flags, and it leans towards saying nothing: one cookie that fits is
enough, so a site whose login has another name is not remarked on when it sets another `HttpOnly`
cookie, and it can't tell a session that has expired. The lines at start and after a re-read are left
out for `--quiet` runs and shims, which would repeat them on every call, and nothing is said for the
`capture` method, which copies a request's header and so sees no flags
([ADR 0053](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0053-say-when-no-cookie-looks-like-a-login.md)).

### Firefox

ssoxy reads the profile Firefox opens, unless `--profile` names another. Firefox, ESR, Beta,
Developer Edition and Nightly share one list of profiles, `profiles.ini`, where each installation
that has run names the profile it opens, even after it is removed. When the list names more than
one, or none, ssoxy reads every profile and needs exactly one logged in to the site, and every other
one readable (see [Profiles](#profiles)). It sends the cookies a normal window sends: not those of
containers or private windows, and a partitioned cookie only to the site it was set under. See
[Firefox](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#firefox) in the security model.

- Session-only cookies reach the disk with Firefox's next session save, at most 15 seconds after a
  page load or other tab change, or up to an hour after one once Firefox has been
  [idle for 3 minutes](https://github.com/mozilla-firefox/firefox/blob/ee23a38e85184f2c37c9f1ee1e2372f8221ba565/browser/app/profile/firefox.js#L1594-L1598).
- After Firefox quits, its session store still holds them, so ssoxy keeps sending them, though
  Firefox drops them at its next start unless it restores the previous session.
- If `cookies.sqlite` can't be read, or no copy of the session store can, ssoxy counts the whole
  profile as one it could not read (see [Profiles](#profiles)), even when the other one reads.
- With "Never remember history", Firefox keeps cookies only in memory, so ssoxy finds none, and its
  error says so.
- On Linux, ssoxy finds profiles in `~/.mozilla/firefox` (and Snap's and Flatpak's), but not in
  `~/.config/mozilla/firefox`, where Firefox 147 and later
  [create new ones](https://bugzilla.mozilla.org/show_bug.cgi?id=259356) when `~/.mozilla` doesn't
  exist.
  <!-- TODO: remove this limit once https://github.com/teng-lin/rookie-cookies/issues/94 is fixed and released. -->

## The capture method

The capture method copies the session out of DevTools in the browser's window instead of reading
the cookie store. It runs on Windows, macOS and Linux (Wayland), and can drive any of the
Chromium-based browsers, though its end-to-end tests drive only Chrome, and Chromium on KDE.

The shortcuts it sends need a keyboard layout with Latin letters; with a Russian, Greek or other
non-Latin layout active, switch layouts first.

### macOS

The capture method needs the Accessibility permission for the app you run it from (your terminal,
or the app that starts ssoxy), and macOS asks for it the first time. That grant covers everything
the app runs, not only ssoxy.

### Linux

The capture method runs on Wayland desktops whose portal offers remote control: GNOME and KDE
Plasma, not Sway, Hyprland or other wlroots compositors, and not X11. It types through the
desktop's RemoteDesktop portal, so the first capture shows the desktop's own dialog: on GNOME turn
on "Allow Remote Interaction" and choose Share, on KDE choose Approve. Both remember the choice by
default, and later runs start without asking.

It reads DevTools over the accessibility bus, never the clipboard, so launch mode starts the browser
with accessibility on. Attach mode drives the browser you already run, which has to have started
with accessibility on: start it with `ACCESSIBILITY_ENABLED=1` in its environment, or turn
accessibility on for the session, then restart the browser:

- GNOME: `gsettings set org.gnome.desktop.interface toolkit-accessibility true`
- KDE Plasma and others: `busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true`

ssoxy refuses otherwise, before it asks for the keyboard. As on macOS, the keyboard layout needs
Latin letters (KDE is not tested). Before each burst of keys it checks that the browser's window is
the active one, and stops if it is not. See
[ADR 0009](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0009-wayland-screen-methods.md).
