# Privacy policy

This policy covers the ssoxy browser extension (in the Chrome Web Store and Edge Add-ons, or loaded
from this repository) and the `ssoxy` program it works with. The developer collects no
data: nothing in ssoxy sends anything to the developer, and it sends cookies only to the site you
name, directly or through the proxy server your system is configured with.

## What the extension reads

- The cookies of the sites you allow. The extension has no access to any site until you open it,
  click the ssoxy icon and allow it; the browser asks you to confirm. When the `ssoxy`
  program on your computer asks for one of those sites, the extension reads the cookies the browser
  would send to it, including session cookies, and passes them to that program. They come with
  the site's partitioned cookies, the ones it set while embedded in other sites; the program drops
  all of those but the ones a direct visit to the site would send. For a site you haven't allowed
  the extension answers with an error instead.
- Pages of the sites you allow, when `ssoxy web` on your computer asks for one. The extension
  opens the page in a background tab, waits for it to load, reads its HTML (and, when asked, the
  file the page links as its search description), passes them to that program and closes the
  tab. When the program reads a page for its text (`ssoxy web fetch`, or `ssoxy web website` on a
  site with no definition) and one that is no web page (JSON, XML, plain text) was redrawn, by a
  viewer extension of yours or by the browser itself, the extension also asks the site for that
  address once more, with your cookies, and passes what it sends to the program. So such an address
  is requested twice. It doesn't ask again after an error, and follows no redirect there. When the
  page is at a captcha or sign-in address instead, the program can ask it to keep that tab, bring it
  to the front for you to answer, read it again, and close it after; the extension closes a kept tab
  after six minutes in any case. While it reads, a browser rule on
  that tab blocks its top-level loads (a redirect, a script or a meta refresh) to any host the
  program didn't ask for, and the extension closes the tab unread. Three things still go out with
  your cookies: a load to a host the program asked for but you haven't allowed in the extension
  (the extension can't see that tab's address, so after about a second it closes the tab, unless
  the page has moved on by then to an address it can see, which it reads); the page's own images,
  scripts, frames and other requests, as on any visit; and anything from a tab kept for you, which
  has no rule, so you can sign in wherever the site sends you. After a tab closes at an address the
  extension can't see, the program may ask where that address goes, with no cookie. If the address
  answers with a web page of its own, the program has the extension open it once more. So a redirect
  is loaded twice when only your signed-in visit gets it, when only the first visit does (a one-time
  link), or when the page makes it with a script or a `<meta>` tag.
  Before the program has the extension open a page at an address that you or your agent gave, it
  asks where that address leads with a request of its own: from your computer, with no cookie, and
  reading only the answer's headers. When it leads to a file, no tab opens, so the browser doesn't
  save it to your downloads.
  For a site you haven't allowed the extension answers with an error and opens nothing. Its tabs
  sit in a tab group named ssoxy at the end of the tab strip, after your own tabs, led by a first
  tab that says what the group is for. That first tab, and so the group, stay after a read; close
  the tab to remove them, and the next read makes them again.
  A tab kept for you leaves the group. To find that group the extension asks the browser for the
  groups with that name in the tab's window, and skips one you collapsed or shared; it doesn't
  read or change your other groups. The browser saves every tab group, and tab group sync can
  carry it to your account and other devices: the saved ssoxy group holds the first tab's
  address, and during a read the page's address and title too. If the tab, its window or the
  browser closes during a read, the page can stay in that saved group; you can delete it from the
  saved groups.
- Actions you start in `ssoxy web` (such as activating coupons) on the sites you allow.
  The extension opens a tab in the ssoxy group, loads the action's pages there, reads them, and
  clicks one element at a time after the program has checked what it is; it never types into a
  page. While the action runs, browser rules block any top-level load in its tabs to a site
  outside the action's own. Two more rules reach past those tabs, only while the action runs, so
  a page of the action can't get around the first one:
  - A POST, PUT, PATCH or DELETE request without a tab (a site's service worker passing a form
    on) that a page or the service worker of one of the action's sites starts, to another site.
    The action's sites match by name and their subdomains, so `api.example.com` is another site
    for an action on `store.example.com`. So while the action runs, these are blocked too: a
    form or a script's request that you send from your own tab on one of the action's sites
    through its service worker to another site, and that service worker's own such requests to
    other sites (a background sync, a push).
  - During each click (usually a second, at most a few), a top-level load that a page on the
    action's sites starts to another site, in a tab opened after the click began. A link from
    one of the action's sites that you open in a new tab during a click is blocked too.

  The rules and the tabs go when the action ends. A page the action hands to you (the step that
  goes on to another site) leaves the ssoxy group and the action at once, without rules, and the
  action does nothing more in it; when it was the action's last tab, the action ends then.
- Addresses: the current tab's, when you click the ssoxy icon, to show the buttons that allow or
  remove that site, and the address of each site the program asks about.
- The sites you have allowed: the popup and the options page list them, and show whether the
  ssoxy program is connected. When you first add the extension (not on an update), it opens a
  tab with a short welcome page that says the same. These pages make no network request.

The extension keeps none of this. Its storage is the numbers of the tabs it opened: those of
a page read or an action in the extension's local storage, cleared when the browser starts, and
those kept for you in the browser's session storage, with an alarm each; all go with the tab. It
also keeps the list of sites you allowed (see below).
After the extension's background worker restarts, it closes the read and action tabs it left;
after the extension updates, only those still in the ssoxy group. After the browser restarts,
when tab numbers start over, it drops the list and closes nothing; the browser remembers which sites you
allowed, and you can remove them from the same popup or from the browser's extension settings.
It has no content scripts that run on their own: it runs a script only in a tab it opened to read
an allowed page, and makes no network requests besides loading that page, the search description it
links, a redrawn response it asks for again (above), and the page's own request that a site
definition or `ssoxy web probe` has it make again.

## The list of allowed sites

Each site you allow is also written to the browser's sync storage (`chrome.storage.sync`), one
entry per site, named by its pattern, such as `*://grafana.example.org/*`. The browser's
permissions alone stay in one browser. With sync on
(Chrome sync in Chrome, your Microsoft account's sync in Edge), the browser sends the list to your
account and to your other browsers, as it does for any extension's synced settings. The developer
never receives it. A browser that doesn't allow those sites yet then offers, in the popup, to allow
them again with one click, since only you can allow a site. The list holds site names, which may
be names of your company's internal sites, and never cookies or pages. You can see it on the
options page, and removing a site there or in the popup removes it from the list and from every
browser that syncs it. A site you remove in the browser's own extension settings stays on the list
and is offered again in the popup. Turn off Extensions in the browser's sync settings, or sync altogether, to keep the list on
this computer. Sites you allowed before the extension kept this list are added when it starts.

## What the program reads of your computer

On Windows, the `ssoxy` program that your browser starts for the extension follows whether your
display is off for as long as it runs, and notes the processors' time counters as each page load or
action step starts. It reads whether your session is locked and how long the keyboard and mouse have
been idle when a load or step gets no answer or can't be read, and when `status` is asked. It also
counts its own page loads under way. On Linux it reads only the processors' counters and counts the
loads; on macOS it only counts them.

It reports what it saw in two cases only: when your browser doesn't answer a page load or an action
step in time, and when `status` is asked. The report goes, in that error or in `status`, to whatever
asked: a command prints it, and with `ssoxy mcp` your MCP client gets it and may pass it to its
model. None of it goes to the extension, and ssoxy writes none of it to disk or to its log.

## Where the cookies go

The extension sends cookies only through the browser's native messaging to the `ssoxy`
program installed on the same computer. That program:

- passes them over a local channel only your user account can open (a Unix socket in a private
  folder, or a Windows named pipe restricted to your account) to the `ssoxy` command that
  asked: `run`, `mcp`, `request` or a shim, which attach them to requests, `ssoxy web`, which loads
  pages with them, or `cookies`, which prints only their names. Any program that runs as your user can open that channel and ask for an allowed
  site's cookies;
- keeps them in memory for that run, and attaches them only to requests for the site you named,
  sent directly or through the proxy server your system is configured with;
- never writes cookie values to disk, logs or error messages. It prints the names of the cookies
  it sends, and the site.
- keeps a local log, `log.jsonl` in its data folder, of what it did for you: the commands it ran,
  the tools and actions agents used, the host of each site and how each ended, with no cookie, no
  query string, no search text and no page content. It never leaves your machine, is readable only
  by you on Linux and macOS, holds at most about 8 MiB, and `ssoxy log` shows it. `"log":
  {"enabled": false}` in the config file turns it off (an action's lines stay, as its daily limit
  counts them), and `"keep-days"` ages lines out: one is kept at least that many days and goes
  within about three times that. See
  [the local log](https://ssoxy.felipecrs.com/reference/log/).

Nothing is sold, shared with third parties, or used for advertising, analytics or any purpose but
letting your own local tools use your own session.

The use of information received from Google APIs will adhere to the
[Chrome Web Store User Data Policy](https://developer.chrome.com/docs/webstore/program-policies/),
including the
[Limited Use](https://developer.chrome.com/docs/webstore/program-policies/limited-use)
requirements.

## Contact

Questions about this policy: <https://github.com/felipecrs/ssoxy/issues>. The security model, with
the details above, is in [SECURITY.md](SECURITY.md).
