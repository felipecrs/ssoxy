# ADR 0019: Agents act in the user's signed-in session through recipes, and the user confirms each action

Status: accepted (2026-12-04). [ADR 0038](0038-one-output-contract.md) (2026-12-09) renames the outcome `needs_you` to `needs_user`, ends `--show-challenges` (a check is waited for wherever somebody can be asked) and moves the audit log into the one local log ([ADR 0042](0042-one-local-log.md)). Its recipe vocabulary and its `sites` folder are changed by [ADR 0039](0039-catalog-format-and-naming-rules.md) (2026-12-09): one vocabulary for entries and recipes (`css`, `ready`, `each`, JSON Pointer), and the folder is `catalog/`. On 2026-12-27 the free-game claims (Epic, GOG, Luna) and the IndieGala spin were removed, as [epic-free-games-claim](https://github.com/spin311/epic-free-games-claim) claims free games, and with them the public-JSON list source and the `strip` field, which only those recipes used.

## Context

ssoxy lets an agent do what the user can already do in their browser. Until now that meant
reading: sessions for CLIs and MCP servers, and ADR 0017's web tools. The next ask is acting:
things an agent does in the user's signed-in session, such as claiming this week's free games on
the Epic Games Store, GOG, IndieGala and Prime Gaming, or turning on cashback at a store before a
purchase. Each one changes the user's account, so neither the agent nor the site's page may be
the one that decides it happens.

The feature has to be generic. Free games are the worked example and the first built-ins, but
nothing in ssoxy's code may know about a store: site behavior is data, and the built-ins use the
same format any site file uses.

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
question is about a click on `ref=e42`. The user needs to see "add Overclocked to your GOG
library and subscribe to GOG's marketing email".

free-games-claimer has the domain knowledge but can't be reused here. Its AGPL is incompatible
with shipping it inside ssoxy's MIT binaries. It types the user's password and TOTP secret, and
it hides automation, which ADR 0017 rules out. Its scripts also show where the risks are: every
field it fills is a credential, a one-time code, a PIN or a made-up birth date.

### What the sites show signed out

Read on 2026-12-04 with headless Chrome 158 on a throwaway profile, one page every few seconds.
No account was signed in, nothing was claimed and no cashback was activated.

| Site | Page | Result |
|---|---|---|
| Epic | `store-site-backend-static-ipv4.ak.epicgames.com/freeGamesPromotions` (plain GET) | 200, 45 KB of JSON: 12 offers, one free now (Strange Antiquities, R$0 from R$46.99, until 2026-12-10). TerraScape also has a current promotion, at 70% off: "free" has to mean a price of 0, not "on promotion" |
| Epic | `store.epicgames.com/en-US/free-games`, `/p/<slug>` | Cloudflare's "Just a moment..." both times: the store turns away a browser marked as automated |
| GOG | `www.gog.com/en/` | The giveaway banner (`selenium-id="giveawaySection"`): Overclocked: A History of Violence, 33 h left, "Add to library". The text under the button: clicking it agrees to marketing email from GOG and its partners |
| IndieGala | `freebies.indiegala.com`, a product page | 9 free games. Signed out, "ADD TO LIBRARY" only sends you to sign in (`loginRedirectAnchor`). Signed in (the owner's browser, 2026-12-04), the page has no claim button at all: an icon links to the library, and the text says the game is in its "Showcase" section. There is nothing to claim, so IndieGala's built-in action is its daily Wheel of Fortune instead |
| Prime Gaming | `gaming.amazon.com/home` | Redirects to `luna.amazon.com/claims/home`: Prime Gaming is now Amazon Luna. 11 games (`data-a-target="FGWPOffer"`); a game delivered on Epic says "Link your Epic Games Store account to get this game" |
| Méliuz | `www.meliuz.com.br/desconto/cupom-magazine-luiza`, `.../cupom-desconto-amazon`, `.../cupom-aliexpress` | Each store's page has one hero section with `data-has-cashback` and a button "Ativar até 10% de cashback" whose `data-redirect-url` is `meliuz.com.br/redirecionar2/oferta/<id>`: activating means following Méliuz's redirect to the store. Amazon shows `data-has-cashback="false"`. Every page also holds a hidden sign-up form with a password field |

## Decision

ssoxy adds **actions**: recipes for one thing on one site, run by `ssoxy web` in the user's
session. The agent can ask for an action, but only the user can say yes to it. For open-ended
browsing ssoxy points to Playwright MCP and Chrome DevTools MCP and builds no generic tools of
its own.

### Recipes are data, in the site catalog

An action lives in a site's file in the catalog of ADR 0017, next to its extractors: a built-in
file under `crates/webtools/sites/`, or one in the user's `sites` folder, which
`ssoxy web add` fills from a path or URL, after listing the hosts the file's actions act
on and asking. There is one catalog, not a second one for actions. An action's origins aren't
among the catalog's session hosts: they get the user's session only while one of its actions
runs or reads its list, and `fetch` loads them in a private context like any other host. A site can have only actions, with no search. The built-in Méliuz action
(`sites/meliuz.jsonc`):

```jsonc
"browser": "user",
"actions": {
  "activate_cashback": {
    "title": "Activate Méliuz cashback at a store",
    "effect": "Activates cashback and opens the store in a tab of your browser: finish your purchase in that tab. Nothing is bought.",
    "origins": ["https://www.meliuz.com.br"],
    "params": { "store": { "title": "The store's page on Méliuz ...", "max_length": 80 } },
    "signed_out": "#btn-header-login",
    "list": { "page": { "url": "https://www.meliuz.com.br/desconto/{store}", "each": ".hero-sec",
      "fields": { ... }, "states": { "no_cashback": ".hero-sec__logo[data-has-cashback=false]" } } },
    "steps": [
      { "goto": "https://www.meliuz.com.br/desconto/{store}" },
      { "stop_if": { "css": "...[data-has-cashback=false]", "outcome": "done", "why": "..." } },
      { "click": { "css": ".hero-sec__redirect-btn button", "text": "cashback" } },
      { "expect": "away" }
    ],
    "limits": { "per_day": 10 }
  }
}
```

- **`params`** are the agent's values, and they go only into URLs: a title for the user and a
  `max_length` (200 at most). ssoxy refuses a run whose params are missing, unknown, blank, too
  long, or hold control characters, Unicode format characters (bidi overrides, zero-width
  characters) or line and paragraph separators, which would show the user one value and send
  another. In a URL a param is percent-encoded, so `../../conta` or `x?redirect=...` stays one
  path segment and can't reach another page or host. A value of `.` or `..` is refused, since a
  URL resolves those segments away; `%2e` stays a segment, as its `%` is encoded too.
- **The recipe's own words** reach the user's confirmation, the agent or the terminal, so each
  must be one plain line, with no control, Unicode format or default-ignorable characters:
  `title` and a param's `title` at most 120 characters, `effect` and each `needs_user` or
  `stop_if` `why` at most 300, and a target's `text` at most 120. A site's `name` follows the
  site file's rule (at most 64 characters; ZWJ, ZWNJ and the emoji and text presentation
  selectors allowed for scripts and emoji) and holds no line separator. A selector holds none of
  those characters either, and a list's state names are lowercase letters, digits and `_`.
  ssoxy refuses a file that breaks this. Text read from a page (an item's id, title, URL, end
  date and notes) is made one line the same way before anyone sees it: line breaks, control
  characters and blank-drawing ones become spaces and the other hidden ones go, so a title
  can't add a line that reads like ssoxy's own. Each field is cut with "…" (an id or a link at
  500 characters, a title at 120) and a list keeps 50 open items and 50 others, so items done
  already can't keep open ones off it; picking by an id that two items
  show alike runs nothing. A message names a page by its whole origin and a cut path, never
  its query, so a long host can't push its real domain out of view.
- **`list` is optional.** With one, the action runs on the items the list finds: a page (CSS
  fields, each the first element it matches, or with `join` every one, joined) or a public JSON
  endpoint (JSON pointers, with `when` conditions such as "the price is
  0 and the end date is in the future"). Each item has an id, a title, a URL (left out when it is
  the id), an end date, notes (the site's own words about what acting implies) and a **state**:
  `open`, or a name the recipe gives (`done`, `no_cashback`) from its `states` mapping. Without
  a list the action runs once. Rows of a page whose ids read the same are one thing shown twice
  (Luna's "top" and "all"), listed once, unless the list says they are `distinct`: then each
  after the first gets ` #2`, ` #3` on its id and title, in page order, skipping a number whose
  id another row already has, and a step finds its row by that number. The number goes on after
  the title is cut to its length, so a long title keeps it.
  Whether an item counts is the recipe's call: ssoxy's code has no notion of a price, a claim or
  a library.
- **`steps`** run once per item, with six kinds: `goto`, `wait` (for a target, or for any of
  a list of them), `click`, `frame` (act inside an iframe whose `src` is on the origins, such as
  Epic's checkout dialog, once the frame's own page has replaced its initial about:blank, which
  the guard reads as off the origins like any other address; a frame that goes back to
  about:blank later is gone, for `expect: gone`, like one taken out of the page; a `srcdoc`
  frame shows its `srcdoc`, never its `src`, so the step refuses it: at once without a `src`,
  after the wait with one),
  `stop_if` (a known outcome, such as "already in your library") and `expect` (what success
  looks like, which every action must have). `expect` is `shown`, `gone`, or `away`: the tab
  rests on a web page off the action's origins (an http or https URL with a host, the same on
  two reads in a row, past the hand-off's redirects), and not on a payment provider. `away`
  exists for hand-offs like Méliuz's, where success is being sent to the store, and it must be
  the last step. The guards come before any `expect`: a page that needs the user never counts as
  done. Leaving the origins is the one guard `away` waits through.
- **`in_item` scopes a step to the item's row.** Some items have no page of their own: a
  coupon is a card on a page of cards, each with an "Aplicar" button alike. A step's target
  with `"in_item": true` looks only inside the item's row of the list page: the first of the
  list's `each` elements whose `id` field reads as the item's. Before a click, the run reads the
  page and finds the row's place among the rows and its text; the browser then finds the rows
  again in the isolated world and clicks nothing when their number changed or that row reads
  otherwise, so a card added, removed or moved in between can't shift the click to another
  card. An item no longer on the page fails with
  nothing clicked. Only steps take `in_item`, and only with a list read from a page; ssoxy
  refuses it on a mark, a state or a `needs_user`. Everything else about a click holds: one
  element, found and hit-tested as it acts, with no typing.
- **No script, no typing.** A recipe can run no JavaScript and type nothing. A recipe added from
  a URL can't read cookies or send them anywhere. ssoxy reads the page, and finds what it clicks, in an isolated world
  (`Page.createIsolatedWorld`): the page's DOM through ssoxy's own copy of the DOM functions, so
  the page's scripts can't change what ssoxy reads or where it clicks. A click finds its element
  again as it acts, on the action's origins and with the recipe's text, scrolls it into view and
  sends `Input.dispatchMouseEvent` at its centre only when `elementFromPoint` there is the element
  or inside it. In a frame, the frame is scrolled into view first, then its place in the page is
  measured and hit-tested too. Reads include what each open shadow root holds, and a click
  aims through open shadow roots: the hit test goes down through them, and the check of what
  the click activates walks up the flat tree, from a slotted node to its slot and out of each
  shadow root, as the click's events go. A closed shadow root can't be read, so neither the
  guards nor the purchase check see inside one: a buy button drawn inside one isn't checked,
  even when its label is slotted in from the page.
- **Origins are pinned.** Each origin is `https://host` with no path, user name or fragment, so
  none can read as another host. A page, frame or `goto` outside the recipe's `origins` stops
  the run, a list page that ends up outside them lists nothing, and a `goto` template can fill
  in a path but never a host. The run's tab carries the user's
  session only to the origins' hosts: a redirect or a click that would take its page elsewhere
  is stopped over DevTools (`Fetch.requestPaused` on top-level documents) before the request
  goes out, the same guard webtools keeps on every tab with the session. The item then comes
  back as `needs_user` at the address it was stopped at: a sign-in there, or a page off the
  action's sites, which ssoxy never waits on. A page on the origins that fails to load is an
  error, never an empty page a step could take as done. The guard is off while the user drives
  a held tab.
- **What isn't stopped.** A page's own frames load where the page sends them; the guards read
  them with the page. A tab a click opens starts loading before ssoxy sees it, so that first
  load goes out with the user's cookies for its host as the browser holds them. The run then
  moves to that tab and puts the same guard on it, so a page there can't take it anywhere else;
  a first page off the origins stops the run before anything else is read or clicked.
- **One hand-off, in the user's browser.** The click right before `expect: away` (Méliuz's
  "Ativar cashback") may take the tab off the origins: ssoxy lifts the guard for that click
  alone. From then on the run reads only the tab's address, never the store's page, and the item
  ends there. The store's tab is the user's: ssoxy leaves it open, and the result says to finish
  the purchase in that tab, where the cashback counts. So such an action runs only in the user's
  own browser (Méliuz's file says `"browser": "user"`), and where ssoxy can't drive it the run
  is refused before the user is asked. A run hands off one item: the items after it don't run,
  since the next would take that tab away.
- **Every click must match exactly one element**, in the page or, with `in_item`, in the
  item's row. A redesign shows up as "found nothing" or `needs_user`, never as a click on the
  wrong thing.

### Guards that the recipe can't turn off

Before every click, and after every page load, the runner checks the page. It stops the run
when it finds any of these, and the item comes back as `needs_user`. Signs of payment come first,
in the top page and in the one frame a `frame` step entered (other frames count by their `src`,
or by a `payment` selector on the `<iframe>` itself), so a captcha, a sign-in or a `needs_user`
page beside one never makes it a page to wait on:

- **Payments.** A page on a payment provider (Stripe, PayPal, Adyen, Braintree, Checkout.com,
  Google Pay, Klarna, Affirm, Mercado Pago, PagSeguro, Pagar.me), or any iframe from one; a card
  field (`autocomplete="cc-*"`, card number or CVV names); what the recipe names in `payment`,
  the site's own payment form (Epic's payment frame); or a recipe's `zero` total that reads
  anything but zero. Before each click ssoxy reads what the click activates (the button or link
  around the spot it hits, the control a label is for, across open shadow roots) with its text,
  image alt text, `aria-label`, `aria-labelledby` and labels, and refuses the click when that
  reads like a purchase: it names one (buy, pay, place order, rent, donate, upgrade, book, join,
  add funds, Pix, comprar, pagar, alugar, assinar, contratar, recarregar, and more) or shows an
  amount other than zero ("Rent HD R$ 14,90"). Only a built-in recipe may click such a button,
  and only while its `zero` total, read in the same evaluation that aims the click, shows zero
  and nothing else ("Free", "R$ 0,00"; not "Total: R$ 0,00"), so a "Place Order" goes through
  at R$ 0,00 and at nothing else.

  For a built-in recipe, reviewed with ssoxy's code, "never pays" is a guarantee. For a recipe
  the user added it isn't: the purchase check is a word list and a price pattern that a page
  can word around, so such a recipe can click any button on its hosts, including a one-click buy
  with a saved card. `ssoxy web add` and the confirmation of every run of such a recipe
  say so. The check fails safe the other way too: a built-in recipe stops if its claim button
  also shows a price or one of those words ("Join the giveaway", "Get (was R$ 59,99)", "Ativar
  até R$ 30 de cashback", a game named "Rent-a-Hero" or "Book of Hours"), and the user sees
  the halt.
- a captcha or a challenge (hCaptcha, reCAPTCHA or Turnstile frames, Cloudflare's "Just a
  moment...", Google's `/sorry/`, Amazon's captcha form), counted only while the browser renders
  it: sites keep a captcha's frames in the page, hidden, until they need one. An invisible
  reCAPTCHA (`size=invisible`, a `.g-recaptcha` submit button) or hCaptcha
  (`checkbox-invisible` frames, an `.h-captcha` submit button) is no challenge. A recipe adds
  the site's own check in `challenge`, judged the same way (Epic's Talon error box);
- a sign-in wall: a sign-in path, or the recipe's `signed_in`/`signed_out` mark. A `signed_out`
  mark stops the run as soon as it shows. A missing `signed_in` mark counts only once the page
  has had its time (right before a click, when a wait runs out, while the user is asked), since
  some sites send every visitor the same page and draw the account menu by script (IndieGala);
- what the recipe names in `needs_user`: account linking, an age gate, a parental PIN, a
  terms checkbox;
- something else on top of the element a click would land on, such as a dialog.

Inside a frame, ssoxy checks the top page too: captchas, `needs_user`, `payment`, payment pages
and fields and the origins on both, and the sign-in marks on the top page.

There is no page-wide "a password field means sign-in" check. Méliuz keeps a hidden sign-up form
with a password field on every page, signed in or not, so that check would stop every run.
ssoxy never types, so such a field is never filled.

ssoxy never solves, fills or works around any of them. When the run is in the user's own
browser and the page is one they can answer there (a captcha, a sign-in, or a `needs_user` page
the recipe names), ssoxy waits for them in that tab, as `ssoxy web` does for any page that
needs them: it brings the tab to the front, asks through the host's form (or, from the shell, where a terminal, a dialog or a
notification reaches the user), and looks at the tab until the guard no longer stops there. Then, if the
tab is back on the action's origins and no guard stops there, it runs that item and the ones
after it once more; the user confirmed them already. (Amended 2026-12-31: a page that cleared by
itself would click a second time, so an item that has clicked goes on only after the user's answer
in the MCP host, and is not waited for where no host asks. At a sign-in in ssoxy's own browser it
never runs again by itself.) If the user took the tab anywhere else,
ssoxy stops, says where it is, and leaves the tab to them as it is. A payment page or form, even
with a captcha or sign-in beside it, or a page off the action's origins is never waited for. While it waits it looks at the tab's address and the
catalog's markers, and reads the whole page, as the action reads it, once those are clear, or
when a captcha's script with no widget is all that set them off (read again only once that
look changes, and never off the action's origins); a tab the user closed ends the wait. Otherwise the result says
which page to open, and the agent runs the action again once the user has dealt with it. For
now no run can wait: ssoxy's own browser has no window, and a run through the extension can't
bring its tab to the user (see "Which browser runs it"), so such a page stops the item.

### Each action is confirmed by the user, not the agent

Two MCP tools, with annotations from
[MCP 2025-11-25, Tools](https://modelcontextprotocol.io/specification/2025-11-25/server/tools):

- `list_actions`: each site's actions, their params, and what each could be done to right now.
  `readOnlyHint`, `idempotentHint`.
- `run_action`: `site`, `action`, `params` and the item ids. It is not read-only, and it is
  `destructiveHint: true`: some effects are more than additive (GOG's marketing opt-in changes
  an account setting). Recipes are written so that a second run finds the work done and changes
  nothing, but ssoxy can't promise that for any recipe, so it doesn't claim `idempotentHint`.

`list_actions`' description names the catalog's actions by id (`gog/claim_free_games`), never
by a recipe's title: a host hands tool descriptions to the model as instructions.

`run_action` never trusts the agent's view. It checks the params, reads the list again, keeps the
ids still `open`, and turns them into a plan: the action, every param value as the agent gave it,
the items, the effect and each site's notes. The plan is kept in the server's memory under a
random id. Then it asks the user:

1. **Form elicitation**
   ([2025-11-25](https://modelcontextprotocol.io/specification/2025-11-25/client/elicitation))
   when the host declares `elicitation.form`. The message starts with ssoxy's own lines: the
   hosts the action acts on, the browser it runs in, and whether it is built in. For one that
   isn't, it names the file the user added it from and says that it can click any button on
   those hosts, including ones that pay with a saved card. The recipe's title and effect follow,
   then each param as a JSON string (`store = "cupom-magazine-luiza"`) and the site's notes.
   Item titles and notes come from the site, so their bidi controls are dropped. The form has one checkbox per item, all ticked, so the user can untick
   some. It contains no links, per the spec's SHOULD NOT.
2. **`input_required`** ([2026-07-28, multi round-trip requests](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/mrtr))
   on hosts that negotiated the 2026 protocol: the same form as an `inputRequest`, with
   `requestState` set to the plan id. The spec warns that the client echoes `requestState`
   back, so it holds no data that ssoxy trusts. A retry whose plan id is unknown, already used
   or older than 10 minutes asks again.
3. **ssoxy's native dialog** (ADR 0011) when the host can't elicit, with "Not now" as the default
   button, as for a screen takeover.
4. Otherwise the tool refuses (`isError`, code `unsupported`) and says in the failure's `user`
   that the user has to confirm: in the host's form once it allows elicitation (for MCPProxy,
   `client_features: ["elicitation"]`), in ssoxy's dialog, or by running the action themselves
   (`ssoxy web actions run <site> <action>`, which asks in the terminal). The refusal names
   no command for the agent to run.

There is no `confirm` argument: anything the model can set, a prompt injection can set too. An
answer of decline, cancel or no time changes nothing, and the tool says so. The agent can't
confirm through MCP. An agent with a shell runs as the user, though: it can run `actions run`
and answer its prompt, and a terminal prompt doesn't stop that. The prompt is there for a user
at a terminal, not as a wall between the user and their own agent.

### Which browser runs it

Actions run where the config's method loads pages (ADR 0025). With `cookies` or `capture`,
`ssoxy web` runs the steps over DevTools in its own headless browser: one tab on its throwaway
profile, opened and closed per run. With the extension method they run in the user's browser,
through the extension (below). A site whose `browser` key is `user` (Epic, Méliuz) runs its
actions only in the user's browser, so in ssoxy's own they fail with `browser_unreachable`. ssoxy
starts or reaches the browser before it asks the user, so nothing fails for want of it once they
said yes.

An action's origins get the user's session only inside the action: while it reads its list and
while it runs. They are not the catalog's search hosts, so `fetch` loads a page there in a
private browser context like any page outside the catalog. A list read doesn't ask the user: it
loads the origins with their session and returns what the list picks from the page to the
agent, and in ssoxy's own profile it copies the user's cookies for them first. `add` says so
before the user adds a file.

ssoxy's own browser has the user's session only where ssoxy copied it in. When a list read
shows the recipe's signed-out mark there, or a run stops at a sign-in, ssoxy copies the origins'
cookies from the user's browser, as `ssoxy web` does at any sign-in wall (ADR 0017), and
reads again or runs that item and the rest once more. A sign-in that is still there tells the
user to sign in to the site in their own browser. ssoxy's browser has no window, so a captcha
there stops the item rather than waiting for the user.

A `frame` step attaches to the iframe's own target when it is cross-site and works in an isolated
world of the frame when it isn't. A click that opens a tab moves the run to that tab, so
Méliuz's hand-off to the store is followed.

With the extension as the config's method, actions run through the extension, never over DevTools:
its act protocol (ADR 0022) opens each run's tabs in ssoxy's tab group, guards them with
`declarativeNetRequest` rules, and reads and aims with the same scripts in its isolated world. ssoxy
still paces, judges every page with the guards above and vets what a click would activate, and the
extension clicks only if that text still reads the same. Its clicks aren't trusted input, and an
address the guard stopped on a host the user never allowed is hidden from it: the run says the page
moved off the action's sites. A tab the page tries to open off the sites opens nothing, and the item
fails. A hand-off is done once its tab leaves the action's sites: the extension gives that page to
the user and reads it no more. If the page is still on the sites 20 s after the click, as long as
the DevTools path waits for `expect: away` (a dialog, or a click the site ignored), the item fails,
and the user checks the page in that tab. A cancelled call ends its run at once, so the extension's
rules go with the action. A run there can't wait for the user yet, so a captcha or a sign-in stops
the item. When the extension can't be reached, the action fails.

### Pace, limits and log

- A recipe sets `limits.pace_ms` (time between page loads and clicks on one site, 3 s by
  default, never under 1 s, shared with `ssoxy web`'s own page loads there) and
  `limits.per_day` (items per site per day, 20 by default, never over 50). ssoxy refuses a recipe
  outside those bounds. Méliuz uses 10 a day: nobody activates cashback at more stores than
  that. A loop can't keep acting or retrying. The day's count and the run happen under a lock
  file per site (`std::fs::File::lock`), so two ssoxy processes can't both take the last one.
- `webtools/actions.jsonl` in ssoxy's data directory gets an `acting` line before every page
  load and click, saying which, and a line per item with its outcome: the time, site, action,
  item, params, how the user confirmed and the host's name. When a captcha or sign-in stopped
  the item, its line says what matched (`cause`: the element, a frame's host and path, a path or
  title, or the recipe's sign-in mark, and the page). If the `acting` line can't be
  written, nothing is loaded or clicked. No cookies, and no keys or codes a site hands out:
  those go only to the user, in the result.
- A run stops when the MCP client cancels the call: the item running ends where it is, is
  logged as stopped and counts toward `per_day`, the rest don't run, and the tab closes. An
  item that hadn't started isn't logged and doesn't count, and one that stopped for the user and
  ran again after they answered counts once.

### What the agent reads

Every observation is compact text, never a screenshot. The steps run inside ssoxy, so the model
spends no tokens on them: it reads the list once and the outcome once. Measured on the saved
pages by `mise x -- cargo test -p ssoxy-webtools what_the_agent_reads -- --nocapture` (tokens as
characters / 4; the page's visible text from the saved page). GOG's saved page is cut down to
its giveaway, so its text says nothing about the real page, and it is left out:

| Site | `list_actions` result | Page's visible text | One 1280×800 screenshot |
|---|---|---|---|
| Luna (11 items) | 2,420 chars, ~605 tokens | ~453 tokens | ~1,365 tokens |
| Méliuz (1 store) | 192 chars, ~48 tokens | ~3,996 tokens | ~1,365 tokens |

A screenshot costs about width × height / 750 tokens
([Claude vision docs](https://docs.claude.com/en/docs/build-with-claude/vision)). A
screenshot-driven agent takes at least one per step, so GOG's claim (open the page, click, check)
costs about 4,000 tokens of images before any reasoning; Epic's (product page, checkout frame,
total, place order, check) about 7,000. With a recipe the same claim costs the list (GOG's is
~121 tokens) and an outcome line per item (~35 tokens). On pages with little text, such as
Luna's, the list is about the size of the text: it carries each item's id (its URL)
and state, so the agent never needs a second read to act. Luna's ids carry a tracking query
that the format can't cut, since `strip` only cuts a suffix.

### Scheduling stays outside ssoxy

ssoxy runs no scheduler. An unattended action would mean acting without the user, and the steps
that change an account are where sites put captchas (Epic's checkout, free-games-claimer's
issues #183 and #2). A periodic check is `ssoxy web actions check`, from the
host's own scheduler (Claude Code's scheduled tasks) or the OS's (cron, Task Scheduler). It is
read-only: it sends one desktop notification (ADR 0008) when an action has new `open` items, and
the user then asks their agent, or runs `actions run`. It reads as any read does, in the browser
the config's method picks.

## Consequences

- Built in, each one a site file in the same format any user site file uses:
  - **GOG, Luna**: claim the free games. A button that changes proves nothing (a
    spinner, "Adding..."), so each run loads the page again and checks that it shows the game as
    the user's, as Epic's does. Luna's games delivered on Epic need the user to link their
    accounts once, a step ssoxy only signals.
  - **Epic**: the list comes from its public JSON. Its pages turn away an automated browser
    (measured above), so its entry says `"browser": "user"`. For a free game its checkout, a
    frame of the store's own in a dialog, says "This is free" and offers "Add to library", which
    reads as no purchase; a checkout that asks to pay has no such button, so the run stops there,
    with only "Get" clicked, and one that holds Epic's payment frame (its `payment`) stops at
    once, never waited for. It then checks the library.
  - **Mercado Livre**: activate the coupons on its `/cupons` page, each in its own card
    (`in_item`). Only a card's "Aplicar cupom" button is clicked, never "Conferir" (an active
    coupon's products), "Inserir código" or a store's follow button, and a coupon counts as
    active once the page, loaded again, says "ativado" in its card. Mercado Livre then applies
    it by itself at checkout. Cards carry no id, and two coupons can share a title ("8% OFF
    INTERNACIONAL" for products and for electronics), so a coupon is known by its title and
    every subtitle line (what it applies to, its minimum purchase, its limit, with `join`), and
    shown by all of them, so two that differ only in their limit read apart. Cards alike in all
    of them are still two coupons (`distinct`): the second reads "#2". The page shows about 80
    cards, most of them active already; the list keeps 50 open coupons, so any past those wait
    for a later run, within the daily limit like any action. Its aria-labels read "Aplicar cupom
    20 reais OFF", so the purchase check takes an amount followed by "OFF" or "de desconto" as a
    discount, not a price.
  - **IndieGala**: spin the daily Wheel of Fortune. Its free games need no claim (above), but
    the wheel is free once a day: its one button sends `POST /ajax/fortune-wheel-redeem` with
    nothing in it, and IndieGala picks the prize. The account menu shows whether a spin is due
    (a "Wheel of Fortune ready!" link) once the page's script has the user's data, so the list
    reads that entry and `actions check` can say when a spin is due. A due wheel opens by itself;
    one the user closed unspun today stays closed, and the run then fails with nothing clicked.
  - **Méliuz**: activate cashback at a store, an action that isn't a claim and takes a param.
    It shows that the language covers more than free games: a param, a state the recipe names
    and a hand-off to another site. Tests use saved pages only: ssoxy's tests never activate
    cashback on a real account.
- Signed-in flows can't be checked without signing in, and ssoxy's tests never act on a real
  account. Each list is tested against a saved page, and each recipe's steps against saved
  signed-out pages and synthetic signed-in ones.
- Méliuz's button may open the store in a new tab. The run follows a tab a click opens (a
  `Target.targetCreated` event with the page as its opener), once it has loaded a web page,
  tested in headless Chrome against local pages; if a site opened it some other way,
  `expect: away` fails safe as "nothing changed". The store's tab stays open for the user;
  whether Méliuz credits a purchase made there is untested, as ssoxy never acts on a real
  account.
- A third party can add an action, but it can only do what the user confirms, on the origins it
  names, with only values the user saw in its URLs. Its clicks on buttons that read like a
  purchase are refused, but that check is a heuristic: on its hosts it can click a purchase
  button worded around it, and `add` and each confirmation say so.
- Later: an agent could draft a recipe for a site that has none, from the page's structure, for
  the user to review and save. Not now: a reviewed built-in is the safe default, and drafting
  needs a review flow of its own.

## Alternatives

- **Generic browser tools in ssoxy**: would duplicate Playwright MCP and Chrome DevTools MCP,
  which already attach to the user's browser, with none of the knowledge of what a click does.
  The docs point there for open-ended tasks.
- **Run free-games-claimer under ssoxy's session**: AGPL, wants the user's passwords and TOTP
  secrets, and hides automation.
- **Price or claim logic in ssoxy's code**: simpler for free games, but every new kind of action
  would need a code change. States and the `zero` total in the recipe cover both, and the rules
  in code are generic: a purchase button needs a built-in recipe and a total of zero.
- **A `confirm: true` argument, or "the host already asked"**: hosts ask about a tool call, not
  about its effect, and a model can set any argument.
- **Recipes as JavaScript, or Playwright scripts:** shorter for complex flows, but a recipe
  added from a URL could then do anything with the user's session.
- **A `fill` step that types declared params:** no built-in action needs typing, and every field
  it could type into is one more place to tell a password, one-time code, PIN or card field
  from an ordinary one, and to catch a page moving the focus. An action that needs a value puts
  it in a URL.
- **A scheduled runner in ssoxy with standing consent:** saves a click a week, but makes a
  daemon that changes the user's accounts while nobody watches. If it's wanted, a standing
  consent the user writes in the config file can be added later.
