# Google Home

<!-- Copied from site/src/content/docs/recipes/apis/google-home.md: edit that page, then run `SSOXY_WRITE_SKILLS=1 cargo test -p ssoxy-webtools skills`. -->

Google's [Home MCP server](https://developers.home.google.com/mcp/home) is the supported route for an
agent to use Google Home. It answered "At least one Home Premium Advanced subscription is required."
(2026-12-16). If you have that subscription, use it: ssoxy has no part in it.

Without it, ssoxy has an **unofficial** [API tool](https://ssoxy.felipecrs.com/web/api-tools/) for the Google Home web app
(home.google.com), which gets the same data from `googlehomefoyer-pa.clients6.google.com` with your
session and the header Google's web apps sign their requests with
([ADR 0060](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0060-sign-requests-as-a-google-web-app.md)).
It is built in, and served once you allow the host.

| Tool | What it gives |
|------|---------------|
| `google-home_list_devices` | Each device's `id`, `name`, `type`, `maker` and `model`, from `StructuresService/GetHomeGraph`. The list stops at 200 devices (`more` says if there were more): the answer has no paging, so there is no way to ask for the rest. |
| `google-home_get_device_state` | For the ids you pass (at most 20): each device's traits, each with its parameters as key and value, from `HomeControlService/GetTraits`. Only the traits on and off, volume, media state and device status come back: they are the ones the entry was checked against. A device's other traits (a camera's stream address, a network's name) are left out, and the answer says that some were. |

The home graph holds your home's address, the linked users' e-mails and every device's local auth token.
The tools map the fields above and nothing else, so none of those reaches the agent. There is no
control tool: no call that changes a device is known, and write tools are not supported
([ADR 0076](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0076-api-tools.md)).

## Turn it on

1. `ssoxy allow add googlehomefoyer-pa.clients6.google.com`. A running `ssoxy web mcp` picks it up
   by itself ([reload](https://ssoxy.felipecrs.com/concepts/how-it-works/#replacing-ssoxy-or-its-config-while-a-server-runs));
   if reload is off, restart the server. Name the host: a wildcard such as `*.google.com` covers
   it, but serves these tools only once the key of step 3 is set too. With the `extension` method,
   also open `https://home.google.com` in the browser, click the ssoxy icon and allow the host
   **and `*.google.com`** (the popup's "Allow \*.google.com instead"):
   Google keeps its login cookies on `google.com`, and the extension reads only the cookies of a
   domain you allowed. That is wide: see the warning in
   [Gmail, Calendar and Tasks](https://ssoxy.felipecrs.com/recipes/apis/gmail-calendar-tasks/#calendar-on-your-browsers-session),
   and remove `*.google.com` when you are done.
2. Find the web app's key. ssoxy ships none ([ADR 0060](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0060-sign-requests-as-a-google-web-app.md)).
   Open `https://home.google.com` signed in, open DevTools (F12), the Network tab, click a request to
   `googlehomefoyer-pa.clients6.google.com` and copy its `X-Goog-Api-Key` header. It is Google's key
   for its own web app, shipped to every browser that opens the page, and Google can change it.
   [#290](https://github.com/felipecrs/ssoxy/issues/290) is about finding it without DevTools.
3. Put it in the [config file](https://ssoxy.felipecrs.com/reference/configuration/), under `web`:

   ```jsonc
   { "web": { "settings": { "google-home": { "key": "AIza…" } } } }
   ```

   A call without it fails as `invalid_input` and says so. ssoxy reads the file at each call.

## What was tested

- **Run by hand on 2026-12-16**, through `ssoxy request --sapisid-origin https://home.google.com`:
  `GetHomeGraph` answered 200 with the home's rooms and devices (name, type, maker), and `GetTraits` for 7
  devices answered 200 with the volume, on and off, media and online state of speakers and TVs.
- **Not run live as an API tool.** The mapping and the request bodies follow the message layouts of the
  community's [ghome-foyer-api](https://github.com/KapJI/ghome-foyer-api) and
  [nestgraph2](https://github.com/mycon/nestgraph2), and are checked against recorded answers whose values
  are invented. The layout of `GetTraits`' request and of a trait's values is the least certain part: if a
  device comes back with no parameters, or the answer has `warnings`, that is where to look, and an issue
  with the shape of the answer (no values) is welcome.

## Risks

The same as [Calendar's](https://ssoxy.felipecrs.com/recipes/apis/gmail-calendar-tasks/): Google's terms bar "automated means" against a
site's instructions and say nothing of a cookie, so this is a gray area and not a supported route. The
key, the host and the layouts are the web app's internals, and can change without notice. This entry is
retired when Google's official route opens to everybody.
