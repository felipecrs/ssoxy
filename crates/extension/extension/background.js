// Answers ssoxy's requests over native messaging, for the sites the user allowed. Every message
// has a `type` (docs/adr/0036-extension-protocol-v2.md). First we say {type: "hello", protocol,
// version, browser}, and the host (`ssoxy` started by the browser) answers {type: "ready",
// protocol, version, browser}, or {type: "error", code, error} when it can't serve us. Then it
// sends {type: "cookies", id, url} and we answer {type: "cookies", id, cookies}, or {type: "error",
// id, code, error}, where `code` is a stable name for what failed. With {type: "read", id, url,
// read}, `ssoxy web` asks for the page itself: it loads in a background tab, is read, and the
// tab closes ({type: "read", id, page}). With `read.keep`, a tab whose page is at one of the `read.stop` paths
// (a captcha, a sign-in) stays open for the user: `ssoxy web` then brings it to the front,
// looks at it again, and closes it, by `read.tab` and `read.op`; it closes by itself KEEP_MS
// after the last of those requests. With `read.scope`, the tab's top-level loads to hosts outside
// it are blocked, redirect hops included, by a declarativeNetRequest rule on the tab that is in
// place before the page loads (as act.js guards an action's tabs), and the tab is watched: the
// moment it is on a host outside the scope, or on one this extension may not see, it closes
// unread. Its tabs sit in an "ssoxy" tab group at the end of their window's tab strip, apart from
// the user's tabs and groups, behind a first tab that says what the group is for; a tab kept for
// the user leaves the group. With `read.request` (a URL path), the page's own request to a path
// ending with it is called again in the page once it has loaded, and its body comes back as
// `page.data`, or the reason it could not as `page.data_error`. With `read.probe`, what the page
// does and holds comes back as
// `page.probe`, as structure only: its own requests, the shape of its JSON data and the names of
// its cookies, never a value (`summarize`, docs/adr/0052-probe-a-page-by-structure.md); with
// `read.probe_request` (a URL path) also the shape of what that request answers, called again as
// `read.request` is. With `act`, a host request is a step of an action: act.js.

// Which patterns a site may be allowed by: scopes.js, with the public suffix list.
importScripts("suffixes.js", "scopes.js", "wanted.js");
const { wide, covers } = globalThis.ssoxyScopes;
const wanted = globalThis.ssoxyWanted;
const HOST = "io.github.felipecrs.ssoxy";
const RECONNECT = "reconnect";
// The protocol this extension speaks, announced in `hello`, and the first ssoxy that speaks it.
// ssoxy and the extension must speak the same one. Raise it only for a change that breaks the
// messages: a new field or a new request type is not one, an extension that doesn't know a request
// type answers `unsupported` (docs/adr/0036-extension-protocol-v2.md).
const PROTOCOL = 2;
const NEEDS_SSOXY = "0.11.0";
// The error answer of a request: `code` is stable (ssoxy matches it), `error` is for people.
const fail = (code, error) => ({ code, error });

// The browser this extension runs in, as `ssoxy --browser` names it, from its brands
// (https://developer.mozilla.org/en-US/docs/Web/API/WorkerNavigator/userAgentData): Brave lists
// "Brave" and has `navigator.brave` (https://github.com/brave/brave-browser/wiki/Detecting-Brave-(for-Websites)),
// Edge "Microsoft Edge", Chrome "Google Chrome", and Chromium only "Chromium". null for any other.
function browserId(nav = navigator) {
  const brands = (nav.userAgentData?.brands ?? []).map((b) => b.brand);
  if (brands.includes("Brave") || nav.brave) return "brave";
  if (brands.includes("Microsoft Edge")) return "edge";
  if (brands.includes("Google Chrome")) return "chrome";
  if (brands.includes("Chromium")) return "chromium";
  return null;
}

let port = null;
// "connecting", "ready", or why the host is not serving, with the stable `code` of why when the
// host or this extension named one, and the `protocol`, `version` and `update` the host announced.
let status = "not connected";
let statusCode = null;
let host = null;
// The browser the host serves ssoxy as, once ready: null when it doesn't know (an older host, or a
// browser `browserId` doesn't know).
let servedAs = null;

// When a host was last started here, by connect(): one older than this extension is let go once it
// has run a minute, no sooner. The welcome page asks for the status every 3 seconds, and an ssoxy
// that isn't updated yet would be started and stopped again each time; a host that started a
// minute ago is the binary on disk already, and the one that it replaces may still hold the
// endpoint.
let startedAt = 0;

function connect() {
  if (port) {
    // A host older than this extension keeps running until its port closes, so an update of ssoxy
    // wouldn't reach it: let it go, and start the binary on disk. It answered every request so
    // far with what to update. One newer than this extension stays, so `ssoxy` can ask for the
    // extension to be updated.
    if (statusCode !== "protocol_mismatch" || host?.protocol > PROTOCOL) return;
    if (Date.now() - startedAt < 60000) return;
    port.disconnect();
    port = null;
  }
  status = "connecting";
  statusCode = null;
  host = null;
  servedAs = null;
  startedAt = Date.now();
  port = chrome.runtime.connectNative(HOST);
  port.onMessage.addListener(onMessage);
  // First, so the host listens on this browser's endpoint: one per browser. A port whose host is
  // missing may already be closed, and a throw here would stop the rest of this script.
  try {
    port.postMessage({
      type: "hello",
      protocol: PROTOCOL,
      version: chrome.runtime.getManifest().version,
      browser: browserId(),
    });
  } catch {}
  port.onDisconnect.addListener(() => {
    // A host that was serving: no client can drive an action without it.
    if (status === "ready") endAll();
    // Keep an error the host sent before it exited; it says more than "Native host has exited."
    if (status === "connecting" || status === "ready") {
      status = chrome.runtime.lastError?.message ?? "the ssoxy host exited";
    }
    port = null;
  });
}

async function onMessage(msg) {
  if (typeof msg?.type !== "string") {
    // A host older than protocol 2 sends {ready}, {error} or {id, url}: it can't be served.
    notServing("protocol_mismatch", null, null);
    if (typeof msg?.id === "number") await reply(msg.id, fail(statusCode, status));
  } else if (msg.type === "ready" && msg.protocol === PROTOCOL) {
    status = "ready";
    statusCode = null;
    // `update_extension`: the version ssoxy needs, when this extension is older (docs/adr/0079-the-binary-tells-the-extension-when-to-update.md).
    host = { protocol: msg.protocol, version: msg.version ?? null, update: typeof msg.update_extension === "string" ? msg.update_extension : null };
    servedAs = msg.browser ?? null;
  } else if (msg.type === "ready") {
    notServing("protocol_mismatch", msg.protocol, msg.version);
  } else if (msg.type === "error" && typeof msg.id !== "number") {
    // The host can't serve this browser, and says why: `code`, and text for people.
    if (msg.code === "protocol_mismatch") notServing(msg.code, msg.protocol, msg.version);
    else notServing(msg.code ?? "failed", msg.protocol, msg.version, msg.error);
  } else if (typeof msg.id === "number") {
    await reply(msg.id, await request(msg), msg.type);
  }
}

// Why the host can't be served, with what it announced (null for one older than protocol 2).
function notServing(why, protocol, version, text) {
  statusCode = why;
  host = { protocol: Number.isInteger(protocol) ? protocol : null, version: typeof version === "string" ? version : null };
  const newer = host.protocol > PROTOCOL;
  status =
    text ??
    (why !== "protocol_mismatch"
      ? "the ssoxy host can't serve this browser"
      : newer
        ? "ssoxy is newer than this extension supports: update the extension"
        : `ssoxy is older than this extension supports: update ssoxy to ${NEEDS_SSOXY} or later`);
  servedAs = null;
}

// The answer of request `msg`: the payload, or {code, error}.
async function request(msg) {
  if (status !== "ready") return fail("protocol_mismatch", status);
  const done = await answerOf(msg);
  // A site the user hasn't allowed is on the icon's badge, and the popup that lists it opens by
  // itself when ssoxy says it may (`prompt`, which an older ssoxy never sends), with the browser
  // brought to the front when ssoxy tells the user of the wait (`front`)
  // (docs/adr/0061-open-the-popup-for-the-allow.md, 0103). Not awaited: it must not slow the answer.
  if (done.code === "site_not_allowed") tell(msg.prompt === true, msg.front === true);
  return done;
}

function answerOf(msg) {
  if (msg.type === "cookies") return answer(msg.url);
  if (msg.type === "read") return readPage(msg.url, msg.read ?? {});
  if (msg.type === "act") return act(msg.act);
  return fail("unsupported", `this extension doesn't know requests of type ${msg.type}`);
}

// The badge and, with `prompt`, the popup, for what ssoxy waits on, in front with `front`. A
// failure changes nothing.
const tell = (prompt, front) =>
  wanted.nudge(chrome.storage.session, chrome.action, prompt, undefined, front ? forward : undefined).catch(() => {});

// Brings the browser's last used window to the front.
const forward = async () => {
  const { id } = await chrome.windows.getLastFocused({ windowTypes: ["normal"] });
  await chrome.windows.update(id, { focused: true });
};

// The most UTF-16 units of an answer the host is sent. It reads 64 MiB at most (MAX_FRAME in
// crates/extension/src/lib.rs, what Chrome documents towards a host) and a unit is 3 bytes of UTF-8
// at most, so 20 million never reach it.
const MAX_ANSWER = 20_000_000;

// Sends the answer to request `id`, typed as the request was; an error as `error`.
function reply(id, answer, type) {
  let msg = answer.error === undefined ? { ...answer, type, id } : { type: "error", id, code: answer.code ?? "failed", error: answer.error };
  let size = JSON.stringify(msg).length;
  // A read that fits without the body still answers: ssoxy then reads the DOM.
  if (size > MAX_ANSWER && msg.page?.body != null) {
    msg.page.body = null;
    size = JSON.stringify(msg).length;
  }
  if (size > MAX_ANSWER) {
    msg = { type: "error", id, code: "too_large", error: `the answer is ${size} characters, more than the ${MAX_ANSWER} that ssoxy takes` };
  }
  port?.postMessage(msg);
}

// What the user allows in the popup so `host` is read: the widest parent domain the session
// `scope` covers it with (`*.example.com`, which the popup offers on any of its hosts, takes the
// session cookie set on that domain too), else the host itself.
function grant(host, scope) {
  const parents = (scope ?? []).filter((p) => {
    const domain = p.startsWith("*.") ? p.slice(2) : "";
    return domain.includes(".") && host.endsWith(`.${domain}`) && !wide(p);
  });
  return parents.sort((a, b) => a.length - b.length)[0] ?? host;
}

// The URL, if it is an http(s) URL of a site the user allowed; else {code, error}. A refusal lists
// the host for the popup only when `asked`: ssoxy asked for the URL and waits for the Allow. Without
// it (the default) the address is one a page chose (a click's link), and a page on an allowed site
// must not put a host there.
async function allowed(url, what, scope, asked = false) {
  let u;
  try {
    u = new URL(url);
  } catch {
    return fail("invalid_url", `not a URL: ${url}`);
  }
  if (u.protocol !== "https:" && u.protocol !== "http:") {
    return fail("invalid_url", `not an http or https URL: ${url}`);
  }
  // `new URL("https://*/").hostname` is `*`: no host is named so, and a row for it would ask for every site.
  if (u.hostname.includes("*")) return fail("invalid_url", `not a host name: ${url}`);
  // chrome.cookies would quietly return nothing for a site without access; say why instead. A
  // permission on a public suffix (`*.com.br`, which older popups offered) doesn't count: it names
  // every site under it.
  const ok =
    (await chrome.permissions.contains({ origins: [`${u.protocol}//${u.hostname}/*`] })) &&
    (await chrome.permissions.getAll()).origins.some((p) => !wide(p) && covers(p, u.hostname));
  if (!ok) {
    const site = grant(u.hostname, scope);
    // The popup lists it under "Requested by ssoxy", so the user needn't open the site first. A
    // storage failure changes nothing about the answer.
    if (asked) await wanted.ask(chrome.storage.session, u.hostname, site).catch(() => {});
    return fail(
      "site_not_allowed",
      `the ssoxy extension is not allowed to read ${what} for ${u.hostname}. Click the ssoxy ` +
        `extension icon and click "Allow ${site}" under "Requested by ssoxy", or open ` +
        `${u.origin} in the browser, click the icon and click "Allow ${site}".`,
    );
  }
  return { url: u };
}

async function answer(url) {
  const checked = await allowed(url, "cookies", undefined, true);
  if (checked.error) return checked;
  // partitionKey {} returns partitioned cookies too; ssoxy keeps the ones for this top-level site.
  const cookies = await chrome.cookies.getAll({ url: checked.url.href, partitionKey: {} });
  return { cookies };
}

// How long a page may take to show its content, as `ssoxy web` waits in its own browser.
const LOAD_MS = 25000;
// How long a tab stays kept for the user after ssoxy last asked about it: past `ssoxy web`'s own
// five-minute wait.
const KEEP_MS = 6 * 60 * 1000;
// The most screens a read scrolls.
const SCROLLS = 10;
// The longest a lone script in the page may take, and the time a read keeps for its scrolls and
// snapshot past LOAD_MS. A script in a frozen tab never settles
// (https://github.com/w3c/webextensions/issues/527): a tab in a group the user collapsed, or a
// kept tab Energy Saver froze after five minutes hidden. Scripts run at once, not when the page
// is idle, so a page still loading answers as it is, and only a frozen or busy tab runs out of
// time.
const RUN_MS = 10000;
// How long a read waits for the request it replays to show in the page's timing list.
const REQUEST_WAIT_MS = 5000;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
// `target` is a tab id, or a scripting target; `world` the world it runs in.
function run(target, func, args = [], ms = RUN_MS, world = "ISOLATED") {
  let timer;
  const timeout = new Promise((_, no) => {
    const late = Object.assign(new Error("the tab didn't answer in time (frozen or busy)"), { late: true });
    timer = setTimeout(() => no(late), ms);
  });
  if (typeof target === "number") target = { tabId: target };
  const ran = chrome.scripting.executeScript({ target, func, args, world, injectImmediately: true });
  return Promise.race([ran, timeout])
    .then(([r]) => r?.result)
    .finally(() => clearTimeout(timer));
}

// Chrome refuses to edit tabs while the user drags one: try again for about 4 seconds, as the tabs
// API docs do (https://developer.chrome.com/docs/extensions/reference/api/tabs#move-the-current-tab-to-the-first-position-when-clicked).
// A longer drag still fails the edit: a read fails, or its tab stays out of the group.
async function edit(f) {
  for (let i = 0; ; i++) {
    try {
      return await f();
    } catch (e) {
      if (i >= 20 || !String(e.message).includes("cannot be edited right now")) throw e;
      await sleep(200);
    }
  }
}

// The tabs kept open for the user: each has an alarm, `keep:<tab id>`, that closes it once
// KEEP_MS passed with no request about it. Alarms outlive this service worker, so a restart
// neither forgets a tab nor leaves it open. Only these tabs can be brought to the front, looked at
// again or closed.
// Every tab this extension makes, and those it is making, so a click can tell them from a tab the
// page opened by itself (act.js).
const made = new Set();
const making = new Set();
function makeTab(props) {
  const p = edit(() => chrome.tabs.create(props)).then((t) => {
    made.add(t.id);
    return t;
  });
  making.add(p);
  p.catch(() => {}).finally(() => making.delete(p));
  return p;
}

// Each kept tab is also in storage.session, `keep:<tab id>`, which is cleared when the browser
// restarts: alarms may outlive a restart, after which tab ids start over and that id may be one
// of the user's own tabs, which is never closed or brought up for an old alarm.
const KEEP = "keep:";
const isKept = async (id) =>
  !!(await chrome.alarms.get(KEEP + id)) && KEEP + id in (await chrome.storage.session.get(KEEP + id));
function keepTab(id) {
  return Promise.all([
    chrome.storage.session.set({ [KEEP + id]: true }),
    chrome.alarms.create(KEEP + id, { when: Date.now() + KEEP_MS }),
  ]);
}
// Stops keeping tab `id` for the user without closing it: its alarm and session entry go.
function unkeepTab(id) {
  return Promise.all([chrome.alarms.clear(KEEP + id), chrome.storage.session.remove(KEEP + id)]);
}
async function letGo(id) {
  chrome.alarms.clear(KEEP + id);
  const mine = KEEP + id in (await chrome.storage.session.get(KEEP + id));
  await chrome.storage.session.remove(KEEP + id);
  if (mine) closeTab(id);
}

// The group of ssoxy's tabs in each window: found by its title, so a group the user renames is
// theirs from then on. Its first tab is always INFO, a page that says what the group is for.
const GROUP = "ssoxy";
const INFO = chrome.runtime.getURL("group.html");
let grouping = Promise.resolve();
// Puts `tab` in its window's group, made when there is none, with INFO first and the group last
// in the tab strip: a tab opens at the end, so a read adds its tab where it opens, and the user's
// tabs never shift for it (they would at the start, by a tab for each read). One tab at a time,
// so two reads at once don't make two groups. Not collapsed: Chrome freezes the tabs of a collapsed
// group, and a frozen tab can't be read. Only the tab strip shows the group: a tab that can't be
// grouped is read all the same.
function group(tab) {
  const windowId = tab.windowId;
  grouping = grouping
    .then(async () => {
      // Not one the user collapsed (its tabs freeze) or shared (its collaborators see its tabs).
      // `shared` is only in Chrome 137 and later, so it isn't in the query.
      const groups = await chrome.tabGroups.query({ title: GROUP, windowId });
      let id = groups.find((g) => !g.collapsed && !g.shared)?.id;
      // Its last tab may have left it since: then it is gone, and a new one is made.
      if (id == null || !(await edit(() => chrome.tabs.group({ groupId: id, tabIds: tab.id })).catch(() => null))) {
        id = await edit(() => chrome.tabs.group({ tabIds: tab.id, createProperties: { windowId } }));
        await edit(() => chrome.tabGroups.update(id, { title: GROUP, color: "grey" }));
      }
      const inGroup = await chrome.tabs.query({ groupId: id });
      let info = inGroup.find((t) => t.url === INFO || t.pendingUrl === INFO);
      if (!info) {
        info = await makeTab({ url: INFO, active: false, windowId });
        await edit(() => chrome.tabs.group({ groupId: id, tabIds: info.id }));
      }
      const first = Math.min(...inGroup.map((t) => t.index));
      if (info.index !== first) await edit(() => chrome.tabs.move(info.id, { index: first }));
      await edit(() => chrome.tabGroups.move(id, { index: -1 }));
    })
    .catch(() => {});
  return grouping;
}

// Closes tab `id`, out of its group first. Chrome saves every tab group: one whose last tab
// closes stays in the user's saved groups, synced to their devices; one whose last tab leaves it
// is deleted. (The group keeps INFO, but the user may have closed it.)
function closeTab(id) {
  return edit(() => chrome.tabs.ungroup(id))
    .catch(() => {})
    .then(() => edit(() => chrome.tabs.remove(id)))
    .catch(() => {});
}

// How long a tab has to show no address before that counts.
const HIDDEN_MS = 1000;
// Watches tab `tabId` against `scope`: its first address outside the scope, or one this
// extension may not see (a site the user didn't allow: no URL at all), closes it and is kept in
// `escaped` ({url} when known). Without a scope it watches nothing.
function guard(tabId, scope) {
  const w = { escaped: null, stop() {}, look() {} };
  if (!scope) return w;
  const hidden = (tab) => tab.pendingUrl === undefined && tab.url === undefined;
  w.look = async (tab) => {
    // A hidden address counts only if it lasts: an event can carry an older snapshot (the blank
    // tab's, from grouping it), and a loading tab shows none for a moment on a busy machine (#394).
    for (const end = Date.now() + HIDDEN_MS; hidden(tab) && !w.escaped; await sleep(50)) {
      tab = await chrome.tabs.get(tabId).catch(() => tab);
      if (Date.now() >= end) break;
    }
    if (w.escaped) return;
    let out = hidden(tab) ? {} : null;
    for (const u of [tab.pendingUrl, tab.url]) if (u && !inScope(scope, u)) out = { url: u };
    if (!out) return;
    w.escaped = out;
    closeTab(tabId);
  };
  const onUpdated = (id, _change, tab) => id === tabId && w.look(tab);
  chrome.tabs.onUpdated.addListener(onUpdated);
  w.stop = () => chrome.tabs.onUpdated.removeListener(onUpdated);
  return w;
}

// Loads `url` in a background tab, waits as `read` says ({ready, scroll, linked, stop}),
// reads it, and closes the tab, or keeps it with `read.keep`. With `read.tab`, acts on a kept tab
// instead: `op` "front", "read" (as it is, or once settled with `read.settle`) or "close".
// Read-only: nothing on the page is clicked or typed into (actions do that: act.js).
// `read.listed: false` is the look ssoxy makes before it tries the page with no session: a refusal
// then isn't listed under "Requested by ssoxy" (docs/adr/0094).
async function readPage(url, read) {
  const checked = await allowed(url, "pages", read.scope, read.listed !== false);
  if (checked.error) return checked;
  const u = checked.url;
  if (read.tab != null) return keptTab(read);
  let tab = null;
  let watch = null;
  let keep = false;
  let allow = null;
  await cleanup;
  try {
    const since = Date.now();
    // Blank first, so its rules are in place before the page's first request. Listed as a run's
    // tabs are, so a new worker closes it when this one stops mid-read (act.js).
    tab = await makeTab({ url: "about:blank", active: false });
    await track(tab.id);
    if (read.scope && !read.scope.includes("*")) allow = await guardRead(tab.id, read.scope);
    await group(tab);
    // A page started while the blank tab still loads can show no address for a moment, as a page
    // on a host the user didn't allow does: let the blank load end first.
    await loaded(tab.id, null, 2000, true);
    // Watched from the moment the page starts loading: a hop to a host the user didn't allow (its
    // address hidden) closes the tab. Not before: a blank tab's address is hidden too.
    // The read then waits as `read` says, not for the load event.
    const at = await edit(() => chrome.tabs.update(tab.id, { url: u.href }));
    watch = guard(tab.id, read.scope);
    await watch.look(at);
    const page = await read_(tab.id, read, true, watch, since);
    if (read.keep && !page.escaped && atStop(read.stop ?? [], new URL(page.url).pathname)) {
      // The user answers there, wherever that takes them: no rule.
      await dropRead(tab.id, allow);
      allow = null;
      keepTab(tab.id);
      await edit(() => chrome.tabs.ungroup(tab.id)).catch(() => {});
      page.tab = tab.id;
      keep = true;
    }
    return { page };
  } catch (e) {
    if (watch?.escaped) return { page: { ...watch.escaped, escaped: true } };
    if (e.gone || /No tab with id/.test(e.message)) return fail("tab_gone", `the tab reading ${u.hostname} was closed`);
    // The tab went to a site the user didn't allow, such as a sign-in page elsewhere.
    return fail("read_failed", `could not read ${u.hostname} in a background tab: ${e.message}`);
  } finally {
    watch?.stop();
    if (tab) {
      // The tab goes before its rules, so it is never unguarded.
      if (!keep) await closeTab(tab.id);
      await dropRead(tab.id, allow);
      await untrack(tab.id);
    }
  }
}

// A page read's rules on tab `tab`: block its top-level loads, but to the exact hosts of `scope`
// (a host, or `*.domain` with its subdomains), redirect hops included. A rule's domain list would
// also let every subdomain of a host through, so each host is a regular expression, in an allow
// rule that outranks the block. One rule per host: Chrome caps a rule's expression at 2 KB of
// memory, which three or four hosts fill. A host too long even alone (60 characters fit, 120
// don't) is allowed by domain, subdomains and all; matching case-sensitively saves nothing
// (measured). Returns the allow rules' ids, for `dropRead`.
async function guardRead(tab, scope) {
  const esc = (h) => h.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const on = { tabIds: [tab], resourceTypes: ["main_frame"] };
  const rules = [{ id: ruleOf(tab), priority: 1, action: { type: "block" }, condition: on }];
  const ids = [];
  try {
    for (const p of new Set(scope)) {
      const host = p.replace(/^\*\./, "");
      const regex = `^https?://${p === host ? "" : "([a-z0-9_-]+\\.)*"}${esc(host)}(:[0-9]+)?/`;
      const fits = (await dnr.isRegexSupported({ regex })).isSupported;
      ids.push(readRuleId());
      const match = fits ? { regexFilter: regex } : { requestDomains: [host] };
      rules.push({ id: ids.at(-1), priority: 2, action: { type: "allow" }, condition: { ...on, ...match } });
    }
    await dnr.updateSessionRules({ removeRuleIds: rules.map((r) => r.id), addRules: rules });
  } catch (e) {
    for (const id of ids) readIds.delete(id);
    throw e;
  }
  return ids;
}

function dropRead(tab, allow) {
  for (const id of allow ?? []) readIds.delete(id);
  return dnr.updateSessionRules({ removeRuleIds: [ruleOf(tab), ...(allow ?? [])] }).catch(() => {});
}

// The ids of the allow rules of the page reads under way, one per host (500 to 999, act.js).
const readIds = new Set();
function readRuleId() {
  for (let id = 500; id < 1000; id++) {
    if (!readIds.has(id)) {
      readIds.add(id);
      return id;
    }
  }
  throw new Error("the pages being read have more than 500 hosts in their scopes, more than the extension can guard at once");
}

async function keptTab(read) {
  const id = read.tab;
  if (!(await isKept(id))) return fail("tab_gone", "the ssoxy extension does not keep that tab");
  try {
    if (read.op === "close") {
      letGo(id);
      return { page: {} };
    }
    const tab = await chrome.tabs.get(id);
    // A frozen tab answers no look, so none renews it, or calls would keep it for good. Bringing it
    // to the front wakes it.
    if (tab.frozen && read.op !== "front") return fail("tab_busy", "the tab is frozen (in a collapsed group, or by Energy Saver)");
    // Asked about, so still wanted (a user slower than one call): its KEEP_MS starts over.
    await keepTab(id);
    if (read.op === "front") {
      await chrome.tabs.update(id, { active: true });
      await chrome.windows.update(tab.windowId, { focused: true });
      return { page: {} };
    }
    if (read.op === "check") return { page: await run(id, check, [read.marks ?? []]) };
    // Back to the page asked for, when the user's answer led elsewhere.
    const since = Date.now();
    // Blank first, as a first read's tab is: the page the user left (maybe outside the scope) is
    // gone before the guard looks, and `settle` waits for the page asked for, not for its `load`.
    if (read.goto && tab.url !== read.goto) {
      await loaded(id, () => edit(() => chrome.tabs.update(id, { url: "about:blank" })), 2000);
      await edit(() => chrome.tabs.update(id, { url: read.goto }));
    }
    const watch = guard(id, read.scope);
    try {
      return { page: await read_(id, read, !!read.settle, watch, since) };
    } finally {
      watch.stop();
    }
  } catch (e) {
    // Mid-navigation, or on a page this extension may not see (the user signing in elsewhere):
    // not yet. The tab goes only when it is closed or its alarm rings.
    if (await chrome.tabs.get(id).then(() => true, () => false)) {
      return fail("tab_busy", `the tab is busy: ${e.message}`);
    }
    letGo(id);
    return fail("tab_gone", `the ssoxy extension does not keep that tab any more: ${e.message}`);
  }
}

// Reads tab `tabId`, first waiting for its content as `read` says when `wait`. A tab that
// `watch` saw leave the scope is closed and not read: {url, escaped}.
async function read_(tabId, read, wait, watch, since = Date.now()) {
  const escaped = () => watch.escaped && { ...watch.escaped, escaped: true };
  // Settling takes up to LOAD_MS; the scrolls and the snapshot then share what is left of
  // LOAD_MS + RUN_MS, at least a second each, so a busy page fails the read within the host's own
  // 45 s wait.
  const end = since + (wait ? LOAD_MS : 0) + RUN_MS;
  const left = () => Math.max(end - Date.now(), 1000);
  let stopped = false;
  // The answer to a script request the page makes itself (`record`), armed on each document the
  // tab shows, before the page asks (docs/adr/0110-record-the-pages-own-script-request.md).
  const capture = wait && typeof read.capture === "string" ? { path: read.capture, key: randomKey() } : null;
  const arm = async () =>
    capture &&
    run(tabId, record, [capture.path, capture.key], left(), "MAIN").catch((e) => {
      if (/No tab with id/.test(e.message)) throw e;
      return false; // about:blank, or a navigation in flight
    });
  try {
    if (wait) {
      // Right away: a page asks for its data as soon as its first script runs.
      while (capture && !watch.escaped && Date.now() < end - RUN_MS && !(await arm())) await sleep(20);
      stopped = await settle(tabId, read.ready ?? null, read.stop ?? [], watch, end - RUN_MS, arm);
      const scrolls = Math.min(Number(read.scroll) || 0, SCROLLS);
      for (let i = 0; i < scrolls && !watch.escaped && Date.now() < end - 1000; i++) {
        // A frozen tab never runs the scroll: stop here and fail on `frozen` below.
        if ((await chrome.tabs.get(tabId)).frozen) break;
        try {
          await run(tabId, () => window.scrollBy({ top: innerHeight * 2, behavior: "instant" }), [], left());
        } catch (e) {
          if (e.late) break; // too busy to scroll: read what is there
          throw e;
        }
        await sleep(600);
      }
    }
    const tab = await chrome.tabs.get(tabId);
    await watch.look(tab);
    if (watch.escaped) return escaped();
    // A frozen tab would only fail the snapshot when the time runs out.
    if (tab.frozen) throw new Error("the tab is frozen (in a collapsed group, or by Energy Saver)");
    // The page's own data request, replayed in the page (docs/adr/0048-replay-the-pages-own-request.md).
    // Not on a captcha or sign-in page, which never makes it: the user is needed at once. The page
    // makes it as it loads, so it is in the timing list once the content is in: wait for it at most
    // REQUEST_WAIT_MS.
    let replayed;
    if (typeof read.request === "string" && !stopped) {
      const budget = left();
      const wait = Math.min(REQUEST_WAIT_MS, budget / 2);
      replayed = (await run(tabId, replay, [read.request, wait, budget - wait], budget, "MAIN").catch((e) => ({ error: e.message }))) ?? {};
    } else if (capture && !stopped) {
      const budget = left();
      const wait = Math.min(REQUEST_WAIT_MS, budget / 2);
      replayed = (await run(tabId, recorded, [capture.key, wait], budget, "MAIN").catch((e) => ({ error: e.message }))) ?? {};
    }
    // What the page does and holds, as structure. Not on a captcha or sign-in page: it shows none.
    let probed;
    if (read.probe === true && !stopped) {
      probed = await probeOf(tabId, typeof read.probe_request === "string" ? read.probe_request : null, left);
    }
    const ms = left();
    const page = await run(tabId, snapshot, [read.linked ?? null, ms / 2, read.body === true], ms);
    if (probed) page.probe = probed;
    if (replayed) Object.assign(page, replayed.text === undefined ? { data_error: replayed.error ?? "no answer" } : { data: replayed.text });
    // The tab may have left the scope while the snapshot ran: the guard closed it then, and the
    // snapshot shows the page from before.
    await watch.look(await chrome.tabs.get(tabId));
    return escaped() || page;
  } catch (e) {
    // The tab may have just left the scope, with the guard still waiting for its address.
    await chrome.tabs.get(tabId).then(watch.look, () => {});
    if (watch.escaped) return escaped();
    throw e;
  }
}

chrome.tabs.onRemoved.addListener((id) => {
  made.delete(id);
  chrome.alarms.clear(KEEP + id);
  chrome.storage.session.remove(KEEP + id);
});

// Whether `url`'s host is one of `scope`'s: a host, `*.domain` (with the domain), or `*`. Only
// web pages count: an error page, or a tab that has loaded nothing yet (""), sends nothing.
function inScope(scope, url) {
  let u;
  try {
    u = new URL(url);
  } catch {
    return true;
  }
  if (u.protocol !== "https:" && u.protocol !== "http:") return true;
  const host = u.hostname.toLowerCase();
  return scope.some(
    (p) => p === "*" || p === host || (p.startsWith("*.") && (host === p.slice(2) || host.endsWith(p.slice(1)))),
  );
}

// Whether `path` holds one of the `stop` paths as whole segments in a row: "/login" matches
// "/en/login" but not "/docs/login-flow". As `ssoxy web` matches them.
function atStop(stop, path) {
  const segs = (p) => p.toLowerCase().split("/").filter(Boolean);
  const have = segs(path);
  return stop.some((m) => {
    const want = segs(m);
    return want.length > 0 && have.some((_, i) => want.every((w, j) => have[i + j] === w));
  });
}

// Waits until `ready` matches, or the loaded page's text stops changing, as `ssoxy web` does,
// until `deadline`. A page at one of the `stop` paths (a captcha, a sign-in) never shows the
// content: read it at once, and say it stopped (true).
async function settle(tabId, ready, stop, watch, deadline, arm) {
  let last = null;
  let stable = 0;
  while (Date.now() < deadline) {
    await sleep(400);
    await watch.look(await chrome.tabs.get(tabId));
    if (watch.escaped) return false;
    await arm?.(); // a redirect's document is a new one
    let p;
    try {
      // At least a second, so a live page near the deadline still answers.
      p = await run(tabId, probe, [ready, stop], Math.max(deadline - Date.now(), 1000));
    } catch (e) {
      // A frozen tab fails the read at the deadline; a busy one may still answer the snapshot.
      if (e.late && (await chrome.tabs.get(tabId)).frozen) throw e;
      continue; // a navigation in flight, or a busy page
    }
    // A response that isn't HTML (JSON, text, an image) has no text to watch: it is all in once
    // the document is parsed, and a slow one comes in parts.
    if (!p || p.ready || p.stopped || (!p.html && p.parsed)) return !!p?.stopped;
    // Text stands still while the server holds the rest of the HTML back (a shell flushed before
    // its results): it counts once all of it is in, as in `ssoxy web`.
    stable = p.arrived && p.len > 0 && p.len === last ? stable + 1 : 0;
    last = p.len;
    if (stable >= (p.complete ? (ready ? 8 : 1) : 8)) return false;
  }
  return false;
}

// Runs in the page. `stopped`: the path holds one of the `stop` paths as whole segments in a
// row, as `ssoxy web` matches them: "/login" matches "/en/login", not "/docs/login-flow".
function probe(ready, stop) {
  const segs = (p) => p.toLowerCase().split("/").filter(Boolean);
  const have = segs(location.pathname);
  return {
    stopped: stop.some((m) => {
      const want = segs(m);
      return want.length > 0 && have.some((_, i) => want.every((w, j) => have[i + j] === w));
    }),
    complete: document.readyState === "complete",
    parsed: document.readyState !== "loading",
    // This runs in the extension's isolated world, where the page can't replace `performance`;
    // guarded anyway, as browser.rs is, which runs in the page's own world.
    arrived:
      document.readyState !== "loading" ||
      (globalThis.performance?.getEntriesByType?.("navigation")?.[0]?.responseEnd ?? 0) > 0,
    len: document.body?.innerText.length ?? 0,
    // Only once the page is parsed: while it streams in, `ready` can match its first result.
    ready: !!ready && document.readyState !== "loading" && !!document.querySelector(ready),
    html: document.contentType.includes("html"),
  };
}

// Runs in the page: whether it still needs the user, without its HTML: its address, title and
// status, and the `marks` its HTML holds.
function check(marks) {
  // The shadow roots `composed` adds too, so a check drawn only in one is still seen.
  const roots = [document.documentElement];
  const seen = (e) => {
    while (e && getComputedStyle(e).display === "contents") e = e.assignedSlot ?? e.parentElement ?? e.getRootNode().host;
    return !e || e.checkVisibility();
  };
  for (const r of roots) {
    for (const e of r.querySelectorAll("*")) {
      if (e.shadowRoot && (e.shadowRoot.querySelector("slot") || !e.textContent.trim()) && seen(e)) roots.push(e.shadowRoot);
    }
  }
  const h = roots.map((r) => r.outerHTML ?? r.innerHTML).join("\n");
  return {
    url: location.href,
    title: document.title,
    status: globalThis.performance?.getEntriesByType?.("navigation")?.[0]?.responseStatus ?? 0,
    type: document.contentType,
    // Changes while the page fills in, its shadow trees too (`innerText` skips them): the server
    // reads it whole again then.
    state: `${document.readyState} ${document.body?.innerText.length ?? 0} ${roots.slice(1).map((r) => r.textContent.length)}`,
    html: marks.filter((m) => h.includes(m)).join("\n"),
  };
}

// Runs in the page's own world ("MAIN"), where `fetch` is the page's: a site that signs its
// requests signs this one too, as it does its own. Calls again, with GET, the latest request the
// page made with `fetch` or XHR to a path ending with `path`, among the entries of its timing list
// on the page's own origin (an image or a script of the page is never one), waiting up to `wait` ms
// for the page to make it, and hands over the body as text, up to MAX characters, if the answer
// came from the page's origin too: {text}, or {error}. The extension never reads it: ssoxy does.
async function replay(path, wait, fetchMs) {
  const MAX = 4 << 20;
  if (typeof path !== "string" || !path.startsWith("/") || path.startsWith("//")) {
    return { error: "the path must start with a single /" };
  }
  const end = Date.now() + wait;
  const find = () => {
    for (const e of performance.getEntriesByType("resource").reverse()) {
      if (e.initiatorType !== "fetch" && e.initiatorType !== "xmlhttprequest") continue;
      let u;
      try {
        u = new URL(e.name);
      } catch {
        continue;
      }
      if (u.origin === location.origin && u.pathname.endsWith(path)) return u.href;
    }
    return null;
  };
  let url;
  while (!(url = find())) {
    if (Date.now() >= end) return { error: `the page made no request to ${path}` };
    await new Promise((r) => setTimeout(r, 250));
  }
  try {
    const r = await fetch(url, { credentials: "include", signal: AbortSignal.timeout(fetchMs) });
    // A redirect may have led away from the page's origin: that answer is not the page's own.
    if (r.url && new URL(r.url).origin !== location.origin) return { error: "the request was answered from another origin", url };
    if (!r.ok) return { error: `the request answered HTTP ${r.status}`, url };
    const text = await r.text();
    return text.length > MAX ? { error: `the answer is over ${MAX} characters`, url } : { text, url };
  } catch (e) {
    return { error: `the request failed: ${e?.message ?? e}`, url };
  }
}

// Runs in the page's own world ("MAIN"), as early as it can: keeps the argument that a script
// loaded from a path ending with `path` hands to its `callback=` (a JSONP request, which may be
// signed, so asking again would fail), up to MAX characters. The page still gets its answer. The
// page may see or change what is kept, so ssoxy trusts none of it. False until there is a page.
function record(path, key) {
  const MAX = 4 << 20;
  if (!/^https?:$/.test(location.protocol)) return false;
  if (window[key]) return true;
  const got = (window[key] = { asked: 0, answered: 0, text: null });
  const look = (s) => {
    if (s.tagName !== "SCRIPT" || !s.src) return;
    let u;
    try {
      u = new URL(s.src);
    } catch {
      return;
    }
    const name = u.searchParams.get("callback");
    const real = name && window[name];
    if (!u.pathname.endsWith(path) || typeof real !== "function") return;
    got.asked++;
    window[name] = function (answer) {
      got.answered++;
      try {
        const text = JSON.stringify(answer);
        got.text = text.length <= MAX ? text : null;
      } catch {}
      return real.apply(this, arguments);
    };
  };
  new MutationObserver((all) => all.forEach((m) => m.addedNodes.forEach(look))).observe(document, { childList: true, subtree: true });
  for (const s of document.scripts) look(s);
  return true;
}

// Runs in the page's own world: what `record` kept under `key`, once each request it saw has its
// answer (a page asks again when the first answer is a refusal), waiting up to `wait` ms:
// {text}, or {error}.
async function recorded(key, wait) {
  const end = Date.now() + wait;
  let before = false;
  for (;;) {
    const got = window[key];
    const late = Date.now() >= end;
    const done = got?.answered >= got?.asked;
    // Done twice in a row: a page asks again a moment after it got a refusal.
    if (got?.text && ((done && before) || late)) return { text: got.text };
    if (late) return { error: "the page got no answer to that request" };
    before = done;
    await new Promise((r) => setTimeout(r, 100));
  }
}

// `ssoxy web probe` (docs/adr/0052-probe-a-page-by-structure.md) tells how a page can be read, by
// structure only. The page's own world can lie to anything that runs in it (a page can replace
// `JSON`, `Object` or `performance` before this runs), so what runs there only COLLECTS, and
// everything is made into structure here, in the service worker, which no page can reach:
//  - `collect`, in the extension's isolated world, where the page can't replace `performance` or
//    the DOM's methods: the timing list, the text of the JSON scripts, the cookie string;
//  - `collectGlobals`, in the page's own world ("MAIN"), the one thing only it can see: the
//    `__…` globals, each as JSON text;
//  - `summarize` writes the answer: the requests by path and the NAMES of their query, the shape
//    of each JSON (a path and a type for each value, never the value: a string is its length),
//    the cookies' names. Nothing the page says is run or believed: it is bounded data.
// Neither collector takes a path or a script from the caller: they are a fixed set of reads.
function collect() {
  const TEXT = 8 << 20;
  let sent = 0;
  const scripts = [];
  for (const s of document.querySelectorAll('script[type$="json" i]')) {
    if (scripts.length >= 40) break;
    const text = s.textContent ?? "";
    const send = text.length <= TEXT && sent + text.length <= 4 * TEXT;
    if (send) sent += text.length;
    scripts.push({ id: s.id, type: s.type, length: text.length, text: send ? text : null });
  }
  const all = performance.getEntriesByType("resource");
  return {
    origin: location.origin,
    total: all.length,
    // The latest 300: the list holds 250 by default.
    entries: all.slice(-300).map((e) => ({
      name: e.name,
      initiatorType: e.initiatorType,
      duration: e.duration,
      responseStatus: e.responseStatus,
      decodedBodySize: e.decodedBodySize,
      encodedBodySize: e.encodedBodySize,
    })),
    scripts,
    cookie: document.cookie,
  };
}

// Runs in the page's own world ("MAIN"): each global named `__…` that holds an object, as the JSON
// text `JSON.stringify` makes of it (its getters and `toJSON` are the page's own code, running in
// its own world), at most 8 MiB of it. A global that can't be written as JSON comes with `error`.
function collectGlobals() {
  const MAX = 8 << 20;
  const NOISE = /^__(REACT_DEVTOOLS|REDUX_DEVTOOLS|VUE_DEVTOOLS|SENTRY|core-js|zone_symbol|ngDevMode|tcfapi|uspapi)/i;
  const out = [];
  let names = [];
  try {
    names = Object.getOwnPropertyNames(window);
  } catch {
    return out;
  }
  for (const k of names) {
    if (out.length >= 20) break;
    if (!/^__\w/.test(k) || NOISE.test(k)) continue;
    try {
      const d = Object.getOwnPropertyDescriptor(window, k);
      if (!d || !("value" in d) || d.value === null || typeof d.value !== "object") continue;
      const text = JSON.stringify(d.value);
      if (typeof text !== "string") continue;
      out.push({ name: String(k).slice(0, 60), length: text.length, text: text.length <= MAX ? text : null });
    } catch {
      out.push({ name: String(k).slice(0, 60), error: "can't be written as JSON" });
    }
  }
  return out;
}

// The lines of `root`'s shape, level by level, so a deep branch never hides its siblings: one for
// each value, its path as a JSON Pointer and its type. An array shows its length and its first
// element, an object each key up to 40, nothing past 6 levels, at most 120 lines and `room`
// characters: a last line "…" says it was cut. Never a value.
function shapeOf(root, room) {
  const key = (k) => (k.length > 60 ? `${k.slice(0, 60)}…` : k).replace(/[\u0000-\u001f\u007f]/g, " ").replace(/~/g, "~0").replace(/\//g, "~1");
  const lines = [];
  let used = 0;
  let cut = false;
  const add = (line) => {
    if (lines.length >= 120 || used + line.length > room) return (cut = true), false;
    lines.push(line);
    used += line.length;
    return true;
  };
  const queue = [[root, "", 0]];
  for (let i = 0; i < queue.length; i++) {
    const [v, path, depth] = queue[i];
    const at = path || "/";
    let ok;
    if (v === null) ok = add(`${at} null`);
    else if (typeof v === "string") ok = add(`${at} string(${v.length})`);
    else if (typeof v !== "object") ok = add(`${at} ${typeof v}`);
    else if (Array.isArray(v)) {
      ok = add(`${at} array(${v.length})`);
      if (v.length && depth < 6) queue.push([v[0], `${path}/0`, depth + 1]);
    } else {
      const keys = Object.keys(v);
      ok = add(`${at} object(${keys.length})`);
      if (depth < 6) {
        for (const k of keys.slice(0, 40)) queue.push([v[k], `${path}/${key(k)}`, depth + 1]);
        if (keys.length > 40) cut = true;
      }
    }
    if (!ok) break;
  }
  if (cut) lines.push("…");
  return { lines, used, cut };
}

// The answer of a probe, as structure, from what `collect` and `collectGlobals` gathered; `path`
// and `body` ({text, url} or {error, url}) are the request `replay` called again, when one was
// asked for. Everything is bounded again, whatever the page said.
function summarize(raw, globals, path, body) {
  const ROOM = 40000;
  const clip = (s, n) => {
    s = String(s).replace(/[\u0000-\u001f\u007f]/g, " ");
    return s.length > n ? `${s.slice(0, n)}…` : s;
  };
  const same = String(raw.origin);
  const API = /\/(api|graphql|gql|rest|trpc|rpc|v\d+|_next\/data)(\/|$)|\.json$/i;
  let cut = false;
  // The request that `replay` made itself is in the list too, as its latest entry: not the page's.
  let entries = Array.isArray(raw.entries) ? raw.entries.slice() : [];
  let total = Number(raw.total) || entries.length;
  if (body?.url) {
    for (let i = entries.length - 1; i >= 0; i--) {
      if (entries[i].name === body.url && ["fetch", "xmlhttprequest"].includes(entries[i].initiatorType)) {
        entries.splice(i, 1);
        total--;
        break;
      }
    }
  }
  const resources = [];
  const other = {};
  for (const e of entries) {
    const kind = e.initiatorType === "fetch" ? "fetch" : e.initiatorType === "xmlhttprequest" ? "xhr" : null;
    if (!kind) {
      const t = clip(e.initiatorType || "other", 20);
      if (Object.keys(other).length < 20 || t in other) other[t] = (other[t] ?? 0) + 1;
      continue;
    }
    let u;
    try {
      u = new URL(e.name);
    } catch {
      continue;
    }
    if (resources.length >= 60) {
      cut = true;
      continue;
    }
    const names = [...new Set(u.searchParams.keys())].slice(0, 20).map((k) => `${encodeURIComponent(clip(k, 40))}=…`);
    const where = u.origin === same ? "" : `${u.protocol}//${u.host}`;
    const r = {
      url: `${where}${clip(u.pathname, 160)}${names.length ? `?${names.join("&")}` : ""}`,
      kind,
      ms: Math.round(Number(e.duration) || 0),
    };
    if (e.responseStatus) r.status = e.responseStatus;
    const bytes = e.decodedBodySize || e.encodedBodySize;
    if (bytes) r.bytes = bytes;
    if (API.test(u.pathname)) r.api = true;
    resources.push(r);
  }
  let room = ROOM;
  const data = [];
  const add = (d, parsed) => {
    if (data.length >= 20) return void (cut = true);
    if (parsed !== undefined) {
      const s = shapeOf(parsed, room);
      room -= s.used;
      d.shape = s.lines;
      cut ||= s.cut;
    }
    data.push(d);
  };
  const parse = (d, text, extra) => {
    try {
      add(d, JSON.parse(text));
    } catch {
      add({ ...d, error: "not JSON", ...extra });
    }
  };
  if (path && body) {
    const d = { source: "request", name: clip(path, 60) };
    if (body.text === undefined) add({ ...d, error: clip(body.error ?? "no answer", 160) });
    else parse({ ...d, bytes: body.text.length }, body.text);
  }
  const named = new Set();
  for (const s of raw.scripts ?? []) {
    if (s.id) named.add(s.id);
    const d = { source: "script", name: clip(s.id || `${s.type} #${(raw.scripts.indexOf(s) + 1)}`, 60), bytes: s.length };
    if (s.text === null) add({ ...d, error: `over the ${8 << 20} characters read` });
    else parse(d, s.text);
  }
  for (const g of globals ?? []) {
    if (named.has(g.name)) continue;
    const d = { source: "global", name: clip(g.name, 60) };
    if (g.error) add({ ...d, error: clip(g.error, 60) });
    else if (g.text === null) add({ ...d, bytes: g.length, error: `over the ${8 << 20} characters read` });
    else parse({ ...d, bytes: g.length }, g.text);
  }
  const names = [...new Set(String(raw.cookie ?? "").split(";").map((c) => c.trim()).filter((c) => c.includes("=")).map((c) => c.split("=")[0]))];
  if (names.length > 40) cut = true;
  return {
    resources,
    resources_total: total,
    other,
    data,
    cookies: names.slice(0, 40).map((c) => clip(c, 60)),
    cut,
  };
}

// The probe of a page (`read.probe`): with `path`, the request of that path called again in the
// page first, as `read.request` is (`replay`), for the shape of its answer.
async function probeOf(tabId, path, left) {
  try {
    let body = null;
    if (path) {
      const budget = left();
      const wait = Math.min(REQUEST_WAIT_MS, budget / 2);
      body = (await run(tabId, replay, [path, wait, budget - wait], budget, "MAIN").catch((e) => ({ error: e.message }))) ?? { error: "no answer" };
    }
    const raw = await run(tabId, collect, [], left());
    if (!raw) return { error: "no answer" };
    const globals = (await run(tabId, collectGlobals, [], left(), "MAIN").catch(() => [])) ?? [];
    return summarize(raw, globals, path, body);
  } catch (e) {
    return { error: String(e?.message ?? e) };
  }
}

async function snapshot(linked, ms, asSent) {
  // The page as it was, with what each displayed open shadow root shows added after its host's
  // own children, unless the shadow tree stands in for them. Only additions: `outerHTML` when
  // there is no shadow root. `COMPOSED` in crates/webtools/src/browser.rs is the same.
  // shortcut: shadow text reads after the host's slotted text, not in its slot's place.
  const composed = () => {
    const root = document.documentElement;
    try {
      const all = [...root.querySelectorAll("*")];
      if (!all.some((e) => e.shadowRoot)) return root.outerHTML;
      // A shadow tree with no slot, on a host with text of its own, shows in that text's place
      // (a relative date over the full one): adding it would say the same thing twice.
      // shortcut: one that shows other words is left out too; compare the texts if that matters.
      const adds = (h) => h.shadowRoot && (h.shadowRoot.querySelector("slot") || !h.textContent.trim());
      const out = document.implementation.createHTMLDocument("");
      const copy = out.importNode(root, true);
      const copies = copy.querySelectorAll("*");
      // A shadow tree's node as the page shows it. A slot's assigned nodes stay in their host.
      const shown = (n) => {
        if (n.nodeType !== Node.ELEMENT_NODE) return out.importNode(n);
        if (getComputedStyle(n).display === "none") return "";
        const e = out.importNode(n);
        if (n.localName !== "slot" || !n.assignedNodes().length) for (const k of n.childNodes) e.append(shown(k));
        if (adds(n)) for (const k of n.shadowRoot.childNodes) e.append(shown(k));
        return e;
      };
      // `display: contents` has no box for `checkVisibility` to see: what holds it says.
      const seen = (e) => {
        while (e && getComputedStyle(e).display === "contents") e = e.assignedSlot ?? e.parentElement ?? e.getRootNode().host;
        return !e || e.checkVisibility();
      };
      all.forEach((host, i) => {
        // A hidden host shows nothing.
        if (!adds(host) || !seen(host)) return;
        for (const k of host.shadowRoot.childNodes) copies[i].append(shown(k));
      });
      // A document without scripts escapes a noscript's markup: put it back as `outerHTML` has it.
      const raw = [];
      for (const n of copy.querySelectorAll("noscript")) {
        for (const t of n.childNodes) if (t.nodeType === Node.TEXT_NODE) t.data = `\0${raw.push(t.data) - 1}\0`;
      }
      return copy.outerHTML.replace(/\0(\d+)\0/g, (_, i) => raw[i]);
    } catch {
      // Too deep, or a form control named like a property: the page without its shadow trees.
      return root.outerHTML;
    }
  };
  let text = null;
  const l = linked && document.querySelector(linked);
  if (l?.href) {
    try {
      // In half the time left, at most 5 s: a slow file is left out, and the page is still read.
      const r = await fetch(l.href, { signal: AbortSignal.timeout(Math.min(ms, 5000)) });
      if (r.ok) text = await r.text();
    } catch {}
  }
  const html = composed();
  const status = globalThis.performance?.getEntriesByType?.("navigation")?.[0]?.responseStatus ?? 0;
  const type = document.contentType;
  // A response that is no web page (JSON, XML, text), as it was sent, when `asSent` (a page read
  // for its text) and something redrew it: a JSON viewer extension of the user's, or Chrome's XML
  // tree. The browser's own view is one `pre`, which ssoxy reads (`plain_view` in
  // crates/webtools/src/browser.rs, on this same `html`). Asked for once more (ADR 0104), past the
  // cache: what a tab moved with `tabs.update` loaded isn't there for the page's `fetch`, which
  // would find an older copy or none. Not after an error, and only an answer like the one the page
  // shows counts: the same status and type, and no redirect, which would take the cookies to an
  // address no rule guards.
  let body = null;
  const ok = !status || (status >= 200 && status < 300);
  if (asSent && ok && !type.includes("html") && type !== "text/event-stream" && /^text\/|json$|xml$/.test(type)) {
    try {
      const [pre, ...rest] = [...new DOMParser().parseFromString(html, "text/html").body.children]
        .filter((e) => e.localName !== "style" && e.localName !== "script");
      if (pre?.localName !== "pre" || rest.some((e) => e.textContent.trim())) {
        const r = await fetch(location.href, { cache: "no-store", redirect: "error", signal: AbortSignal.timeout(Math.min(ms, 5000)) });
        const sentType = r.headers.get("content-type")?.split(";")[0].trim().toLowerCase();
        if (r.status === (status || 200) && sentType === type) {
          body = new TextDecoder(document.characterSet).decode(await r.arrayBuffer());
        }
      }
    } catch {}
  }
  return { url: location.href, title: document.title, html, status, type, linked: text, body };
}

// The listeners make the browser start this service worker when the profile opens.
chrome.runtime.onStartup.addListener(connect);
chrome.runtime.onStartup.addListener(keepSites);
chrome.runtime.onInstalled.addListener(onInstall);
// The first run only, never an update: a page that says what ssoxy is and what to do next.
async function onInstall({ reason }) {
  connect();
  keepSites();
  if (reason === "install") await chrome.tabs.create({ url: chrome.runtime.getURL("welcome.html") }).catch(() => {});
}
chrome.alarms.onAlarm.addListener((alarm) => {
  if (alarm.name === RECONNECT) {
    connect();
    // The badge too: a request is forgotten after a day (wanted.js), with nobody to clear it.
    tell();
  } else if (alarm.name.startsWith(KEEP)) letGo(Number(alarm.name.slice(KEEP.length)));
});
// Try to connect each minute; connect() does nothing while connected. The host may be installed or
// repaired later, another profile that holds the endpoint may close, or the browser may stop this
// worker. Unlike a timer, an alarm also wakes a stopped worker.
chrome.alarms.create(RECONNECT, { periodInMinutes: 1 });
chrome.runtime.onMessage.addListener((msg, _sender, respond) => {
  if (msg?.type !== "status") return;
  connect();
  // A missing host only shows up as a disconnect a moment later. `name` is this browser, for the
  // command that sets ssoxy up for it; `protocol` and `needs` say what the host must speak.
  setTimeout(() => respond({ status, code: statusCode, host, browser: servedAs, name: browserId(), protocol: PROTOCOL, needs: NEEDS_SSOXY }), 500);
  return true;
});

// The sites the user allowed, kept in storage.sync (`site:<origin pattern>`, one key a site) so
// the browser's sync carries the list to the user's other browsers, where the popup offers to
// allow them again: a permission can only be granted from a click, never by sync. The popup closes
// for the browser's prompt, so this worker, not the popup, writes the list. A site allowed here is
// added to the list. Only the popup and the options page remove one (forget() in sites.js): the
// browser's own `permissions.onRemoved` fires for every removal, a toggle on the extensions page
// included, and every other browser would then drop the site too, so one click there could empty
// the list everywhere. A removal made there stays in that browser, and the popup offers the site
// again. A site removed from the list by another browser is removed here.
const SITE = "site:";
const siteKeys = (origins) => (origins ?? []).filter((o) => typeof o === "string" && !wide(o)).map((o) => SITE + o);
const recordSites = ({ origins }) =>
  chrome.storage.sync.set(Object.fromEntries(siteKeys(origins).map((k) => [k, 1]))).catch(() => {});
function revokeSites(changes, area) {
  const gone = Object.keys(changes).filter((k) => area === "sync" && k.startsWith(SITE) && changes[k].newValue === undefined);
  if (gone.length) chrome.permissions.remove({ origins: gone.map((k) => k.slice(SITE.length)) }).catch(() => {});
}
chrome.permissions.onAdded.addListener(recordSites);
// What was granted is no longer asked for, nor on the badge, and the user has answered: the next request may open the popup.
chrome.permissions.onAdded.addListener(({ origins }) =>
  wanted
    .granted(chrome.storage.session, (origins ?? []).filter((o) => !wide(o)), covers)
    .then(() => wanted.answered(chrome.storage.session))
    .then(() => tell())
    .catch(() => {}),
);
chrome.storage.onChanged.addListener(revokeSites);
// Sites allowed before the list existed, or while this worker wasn't running, join it.
async function keepSites() {
  await recordSites(await chrome.permissions.getAll());
}
connect();
// Actions: `act` and its ops.
importScripts("act.js");
