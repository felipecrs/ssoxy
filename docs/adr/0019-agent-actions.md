# ADR 0019: Agents act in the user's browser through vetted recipes, and the user confirms each change

Status: proposed (2026-12-04)

## Context

ssoxy lets an agent do what the user can already do in their browser. Until now that meant
reading: sessions for CLIs and MCP servers, and ADR 0017's web tools. The next ask is acting: claim
this week's free games on the Epic Games Store, GOG, IndieGala and Prime Gaming. Each claim
changes the user's account, so the agent and the site's page must not be the ones deciding.

### What already exists

Looked at on 2026-12-04:

| Project | License | What it does | What it does with captchas, sign-in and 2FA |
|---|---|---|---|
| [Playwright MCP](https://github.com/microsoft/playwright-mcp) | Apache-2.0, 40k stars | ~30 generic tools (`browser_click`, `browser_type`, `browser_run_code_unsafe`, ...). `--extension` drives the user's running Chrome or Edge through its extension, `--cdp-endpoint` any browser | Leaves them to the model. Every click is "Read-only: false". `--allowed-origins` "does not serve as a security boundary", in its own README |
| [Chrome DevTools MCP](https://github.com/ChromeDevTools/chrome-devtools-mcp) | Apache-2.0, 60k stars | DevTools for agents: navigate, click, fill, network, performance. `--autoConnect` attaches to the user's running Chrome 144+ | Same: generic tools, no notion of a side effect |
| [browser-use](https://github.com/browser-use/browser-use) | MIT, 123k stars | An LLM writes Python against raw CDP in a REPL; `Browser('chrome')` uses the user's Chrome | Its cloud browsers hide automation and solve captchas (`solve_captcha()`); passwords go in as `sensitive_data` |
| [free-games-claimer](https://github.com/vogler/free-games-claimer) | **AGPL-3.0**, 4.3k stars | One Playwright script per store: Epic, Prime Gaming, GOG, Unreal. Its own Firefox profile, run from cron | Stealth plugin and Firefox to avoid hCaptcha. Asks for the email, password and TOTP secret (`EG_OTPKEY`) and logs in itself. Fills Epic's age gate with 01/01/1987 and its parental PIN. Notifies through apprise |

Generic browser control over the user's real browser is solved and well maintained: Playwright
MCP and Chrome DevTools MCP both attach to it. Neither knows which click on a page changes the
user's account, so their safety is "the host asks before any non-read-only tool call". That
question is about a click on `ref=e42`, not about "add Overclocked to your GOG library and
subscribe to GOG's marketing email".

free-games-claimer has the domain knowledge but can't be reused here. Its AGPL is incompatible
with shipping it inside ssoxy's MIT binaries. It types the user's password and TOTP secret, and
it hides automation, which ADR 0017 rules out. Its scripts also show where the risks are: every
field it fills is a credential, a one-time code, a PIN or a made-up birth date.

### What the stores show signed out

Read on 2026-12-04 with headless Chrome 158 on a throwaway profile, one page every few seconds.
No account was signed in, and nothing was claimed.

| Store | Page | Result |
|---|---|---|
| Epic | `store-site-backend-static-ipv4.ak.epicgames.com/freeGamesPromotions` (plain GET) | 200, 45 KB of JSON: 12 offers, one free now (Strange Antiquities, R$0 from R$46.99, until 2026-12-10). TerraScape also has a current promotion, at 70% off: "free" has to mean a price of 0, not "on promotion" |
| Epic | `store.epicgames.com/en-US/free-games`, `/p/<slug>` | Cloudflare's "Just a moment..." both times: the store turns away a browser marked as automated |
| GOG | `www.gog.com/en/` | The giveaway banner (`selenium-id="giveawaySection"`): Overclocked: A History of Violence, 33 h left, "Add to library". The text under the button: clicking it agrees to marketing email from GOG and its partners |
| IndieGala | `freebies.indiegala.com`, a product page | 9 free games. Signed out, "ADD TO LIBRARY" calls `loginRedirectAnchor(..., 'loginBeforeAddToLibrary')` |
| Prime Gaming | `gaming.amazon.com/home` | Redirects to `luna.amazon.com/claims/home`: Prime Gaming is now Amazon Luna. 11 games (`data-a-target="FGWPOffer"`); a game delivered on Epic says "Link your Epic Games Store account to get this game" |

## Decision

ssoxy adds **actions**: vetted recipes for one task on one site, run by ssoxy-webtools in the
user's session. The agent can ask for an action, but only the user can say yes to the change.
For open-ended browsing ssoxy points to Playwright MCP and Chrome DevTools MCP and builds no
generic tools of its own.

### Recipes are data, in the site catalog

An action is a new capability kind in a site's catalog file (the site catalog of ADR 0017), next to its extractors:

```jsonc
"actions": {
  "claim_free_games": {
    "title": "Claim the free games on GOG",
    "effect": "Adds each game to your GOG library.",
    "origins": ["https://www.gog.com"],
    "list": { "page": "https://www.gog.com/en/", "items": { ... } },
    "signed_out": "a[href*='/login']",
    "steps": [ { "goto": "{url}" }, { "click": "[selenium-id=giveawayButton]" }, { "expect": ... } ]
  }
}
```

- **`list`** is read-only. It reads a page, or a public JSON endpoint where the store has one, and
  returns the items: an id, title, URL, end date and terms (the site's own text about what the
  change implies), plus a state. Free means a price of 0 where the source states one.
- **`steps`** run once per confirmed item, with six kinds: `goto`, `wait`, `click`, `frame`
  (read and click inside an iframe, such as Epic's checkout on
  `payment-website-pci.ol.epicgames.com`), `expect` (what success looks like, which every
  action must have) and `stop_if` (a known outcome, such as "already in your library"). A click
  can name a `free` element, which must show a price of 0 before the click.
- **No script and no `fill`.** A recipe can run no JavaScript, and it can type nothing. A
  recipe added from a URL can't read cookies or send them anywhere, and every field
  these flows have is something only the user may enter: a credential, a code, a PIN, a birth
  date or a card. Selectors are read by ssoxy against the page's DOM; ssoxy does the clicks
  through DevTools input events, the way Playwright does.
- **Origins are pinned.** A page, frame or `goto` outside the recipe's `origins` stops the
  run, and a `goto` template can fill in a path but never a host.

### Guards that the recipe can't turn off

Before every click and after every page load, the runner checks the page. It stops the run
when it finds any of these, and the item comes back as `needs_you`:

- a captcha or a challenge (hCaptcha, reCAPTCHA or Turnstile frames, Cloudflare's "Just a
  moment...", Google's `/sorry/`);
- a sign-in wall: the recipe's `signed_out` selector, or a password field;
- payment: a card field (`autocomplete="cc-*"`), or a price above 0 near the button;
- account linking, an age gate or a parental PIN: the recipe names these per site.

ssoxy never solves, fills or works around any of them. The user gets the page through a URL
elicitation where the host supports one (MCP 2025-11-25), which is how #89 handles challenges.
Otherwise the result says which page to open in their browser. Once the user has dealt with it,
the agent runs the action again.

### Each change is confirmed by the user, not the agent

Two MCP tools, with annotations from
[MCP 2025-11-25, Tools](https://modelcontextprotocol.io/specification/2025-11-25/server/tools):

- `list_actions`: what each action could do right now. `readOnlyHint`, `idempotentHint`.
- `run_action`: `site`, `action`, and the item ids to act on. It is not read-only, and it is
  `destructiveHint: true` because one of these effects is more than additive: GOG's marketing
  opt-in changes an account setting. It is also `idempotentHint: true`: a second claim finds
  the game already in the library and changes nothing.

`run_action` never trusts the agent's view. It reads the list again, keeps the ids still
claimable at a price of 0, and turns them into a plan: the items, the effect and each site's
terms. The plan is kept in the server's memory under a random id. Then it asks the user:

1. **Form elicitation**
   ([2025-11-25](https://modelcontextprotocol.io/specification/2025-11-25/client/elicitation))
   when the host declares `elicitation.form`. The message says what will happen. The form has
   one checkbox per item, all ticked, so the user can untick some. It contains no links, per the
   spec's SHOULD NOT.
2. **`input_required`** ([2026-07-28, multi round-trip requests](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/mrtr))
   on hosts that negotiated the 2026 protocol: the same form as an `inputRequest`, with
   `requestState` set to the plan id. The spec warns that the client echoes `requestState`
   back, so it holds no data that ssoxy trusts. A retry whose plan id is unknown or older than 10
   minutes asks again.
3. **ssoxy's native dialog** (ADR 0011) when the host can't elicit, with "Not now" as the default
   button, as for a screen takeover.
4. Otherwise the tool refuses (`isError`) and says how to confirm: turn on elicitation in the host
   (for MCPProxy, `client_features: ["elicitation"]`), or run
   `ssoxy-webtools actions run <site> <action>` in a terminal, which asks there.

There is no `confirm` argument: anything the model can set, a prompt injection can set too. An
answer of decline, cancel or no time changes nothing, and the tool says so.

### Pace and log

- One click every 3 seconds per site, inside ADR 0017's page-load pace, and at most 20 items
  per site per day. A loop can't keep claiming or retrying.
- Every confirmed item is appended to `actions.jsonl` in ssoxy's local data directory, as it
  runs and with its outcome: the time, site, action, item, how the user confirmed and the host's
  name. A failure is logged too. No cookies, and no keys or codes a store hands out: those go
  only to the user, in the result.

### Scheduling stays outside ssoxy

Free games come weekly (Epic), monthly (Luna) and every few weeks (GOG). ssoxy runs no scheduler.
An unattended claim would mean confirming without the user, and these are the steps where stores
put captchas (Epic's checkout, free-games-claimer's issues #183 and #2). The weekly run is
`ssoxy-webtools actions check --notify`, from the host's own scheduler (Claude Code's scheduled
tasks) or the OS's (cron, Task Scheduler). It is read-only: it sends one desktop notification
(ADR 0008) when there are new things to claim, and the user then asks their agent, or runs
`actions run`.

## Consequences

- Built in: Epic, GOG, IndieGala and Luna. Epic's list comes from its public JSON. Its claim needs
  `--devtools running`, because its pages turn away the dedicated browser (measured above).
  Luna's games delivered on Epic need the user to link their accounts once, a sign-in that
  ssoxy only signals.
- Signed-in flows can't be checked without signing in to a store, and ssoxy's tests never claim
  on a real account. Each recipe's list is tested against a saved page. Its steps are tested
  against saved signed-out pages and synthetic signed-in ones, and a store's redesign shows up
  as "found nothing" or `needs_you`, never as a wrong click: every click must match exactly one
  element.
- A third party can add an action, but it can only click what the user confirms, on the origins
  it names.

## Alternatives

- **Generic browser tools in ssoxy** (option b): would duplicate Playwright MCP and Chrome
  DevTools MCP, which already attach to the user's browser, with none of the knowledge of what
  a click does. The docs point there for open-ended tasks.
- **Run free-games-claimer under ssoxy's session** (option c): AGPL, wants the user's
  passwords and TOTP secrets, and hides automation.
- **A `confirm: true` argument, or "the host already asked"**: hosts ask about a tool call, not
  about its effect, and a model can set any argument.
- **Recipes as JavaScript, or Playwright scripts:** shorter for complex flows, but a recipe
  added from a URL could then do anything with the user's session.
- **A scheduled runner in ssoxy with standing consent:** saves a click a week, but makes a
  daemon that changes the user's accounts while nobody watches. If it's wanted, a standing
  consent the user writes in the config file can be added later.
