# Privacy policy

This policy covers the ssoxy browser extension (in the Chrome Web Store and Edge Add-ons, or loaded
from this repository) and the `ssoxy-extension` program it works with. The developer collects no
data: nothing in ssoxy sends anything to the developer or to any party other than the site you
name.

## What the extension reads

- The cookies of the sites you allow. The extension has no access to any site until you open it,
  click the ssoxy icon and allow it; the browser asks you to confirm. When the `ssoxy-extension`
  program on your computer asks for one of those sites, the extension reads the cookies the browser
  would send to it, including session cookies, and passes them to that program. For a site you
  haven't allowed it answers with an error instead.
- The current tab's address, when you click the ssoxy icon, to show the buttons that allow or
  remove that site.

The extension keeps none of this. It has no storage of its own; the browser remembers which sites
you allowed, and you can remove them from the same popup or from the browser's extension settings.
It has no content scripts and makes no network requests.

## Where the cookies go

The extension sends cookies only through the browser's native messaging to the `ssoxy-extension`
program installed on the same computer. That program:

- passes them over a local channel only your user account can open (a Unix socket in a private
  folder, or a Windows named pipe restricted to your account) to the `ssoxy-extension run` command
  you started;
- keeps them in memory for that run, and attaches them only to requests for the site you named,
  sent directly or through the proxy server your system is configured with;
- never writes cookie values to disk, logs or error messages. It prints the names of the cookies
  it sends, and the site.

Nothing is sold, shared with third parties, or used for advertising, analytics or any purpose but
letting your own local tools use your own session.

## Contact

Questions about this policy: <https://github.com/felipecrs/ssoxy/issues>. The security model, with
the details above, is in [SECURITY.md](SECURITY.md).
