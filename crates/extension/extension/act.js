// Actions (docs/adr/0022-extension-actions.md): `ssoxy web` drives tabs of this browser through
// `act` ops, one per host request ({type: "act", id, act}). `open` starts a run: a tab in the ssoxy group whose
// top-level loads can't leave the run's sites. Each tab of a run has a declarativeNetRequest
// session rule that blocks its main_frame requests to any other host, redirects included; while a
// run is open, one more rule blocks POST/PUT/PATCH/DELETE without a tab (a service worker passing
// a form on) that the runs' sites start to hosts outside them, and while a click runs, one blocks
// the top-level loads the run's sites start in tabs that weren't open before it. A run ends with
// `close`, after `idle_ms` without an op, when its last tab closes, or when the host disconnects
// or this worker restarts; its rules go with it, and its tabs close unless one is handed to the
// user. `open` may name the run (`run`, a positive integer), so that a `close` can end a run whose
// answer was lost, even one still opening (docs/adr/0043-ask-through-the-host.md). `hold` frees a
// tab's rule while the user answers a page in it, and the next op that loads or clicks guards it
// again. Pages are read and clicked with chrome.scripting in the extension's own world; clicks are
// not trusted input, and a hook in the page's world hands this extension each tab a click would
// open, so it opens guarded.

// How long a run lives without an op: past a five-minute wait for the user.
const IDLE_MS = 6 * 60 * 1000;
// How long a click waits for the page to open a tab, and for the address of a window it opened
// empty: a hidden tab's timers run about once a second.
const OPENS_MS = 1000;
const ADDRESS_MS = 5000;
// How long a hand-off may take to leave the run's sites (a page that fetches first, or a page on
// them that redirects by script): as long as `ssoxy web` waits for a page to change.
const LEAVES_MS = 20000;
// Rule ids: 1, the tab-less rule; 2 to 499, one per click under way, in turn; 500 to 999, a page
// read's allow rules, one per host (background.js, `readRuleId`); a tab's own, past 1000.
const TABLESS_RULE = 1;
const ruleOf = (tab) => tab + 1000;
let clickRule = 1;
const dnr = chrome.declarativeNetRequest;

// Run id (the one `open` named, else its first tab's id) -> {scope, domains, tabs, handed,
// unguarded, idle, timer}. `handed`: tabs a hand-off gave the user, which the run no longer
// drives. `unguarded`: tabs `hold` freed for the user to answer.
const runs = new Map();
// The runs `open` is still making, by id, so that a `close` for one waits for it.
const opening = new Map();
// The ops that load or click in a tab: they guard a held tab again first.
const GUARDED = new Set(["goto", "frame", "aim", "click"]);

// Each tab of a run is listed in storage.local as `act:<tab id>`, which outlives this service worker
// and an update, reload or disabling of the extension. A worker that stopped mid-run leaves a list
// of tabs nobody drives any more: the next one closes them, and drops every rule. Tab ids start
// over when the browser does, so a list from before a browser start is stale: then nothing is
// closed by it. (Page reads list their tabs here too: background.js.)
const ACT = "act:";
// A list from a worker that can't tell yet whether it is this browser session's (below).
const UNSURE = "unsure:";
const track = (tab) => chrome.storage.local.set({ [ACT + tab]: true });
const untrack = (tab) => chrome.storage.local.remove(ACT + tab);
const listed = async (kind = ACT) =>
  Object.keys(await chrome.storage.local.get(null)).filter((k) => k.startsWith(kind));
// Closes the tabs `left` lists (all listed ones by default), with `grouped` only those still in an
// ssoxy group, and unlists them.
async function closeListed(left, grouped = false) {
  left ??= await listed();
  const ours = async (id) => {
    const tab = await chrome.tabs.get(id).catch(() => null);
    if (!tab || !grouped) return !!tab;
    return tab.groupId !== -1 && (await chrome.tabGroups.get(tab.groupId).catch(() => null))?.title === GROUP;
  };
  const ids = left.map((k) => Number(k.slice(k.indexOf(":") + 1)));
  await Promise.all(ids.map(async (id) => (await ours(id)) && closeTab(id)));
  await chrome.storage.local.remove(left);
}
// storage.session holds WORKER from the first worker of a browser session (or of this extension's
// install, update, reload or enabling) on. A worker with it is a restart within this session: the
// list is this session's, and its tabs close wherever they are. One without it can't tell yet, so
// it lists them as UNSURE instead (what is listed from then on is this session's): on
// `onInstalled` (an update or reload, maybe at a browser start) the action tabs still in an ssoxy group
// close, and on `onStartup` (a browser start) none does. After a disabling and enabling, neither
// comes, and they wait for the next. The tabs close before the rules go, so none is left
// unguarded.
const WORKER = "worker";
const cleanup = (async () => {
  const again = WORKER in (await chrome.storage.session.get(WORKER));
  await chrome.storage.session.set({ [WORKER]: true });
  const left = await listed();
  if (again) await closeListed(left);
  else {
    await chrome.storage.local.set(Object.fromEntries(left.map((k) => [UNSURE + k.slice(ACT.length), true])));
    await chrome.storage.local.remove(left);
  }
  const old = await dnr.getSessionRules();
  await dnr.updateSessionRules({ removeRuleIds: old.map((r) => r.id) });
})().catch(() => {});
async function updated() {
  await cleanup;
  await closeListed(await listed(UNSURE), true);
  // A version before ADR 0112 kept a page in its group. Chrome closes it as it updates this
  // extension, but a browser start may bring it back after that.
  const info = chrome.runtime.getURL("group.html");
  const old = (await chrome.tabs.query({})).filter((t) => t.url === info || t.pendingUrl === info);
  await Promise.all(old.map((t) => closeTab(t.id)));
}
chrome.runtime.onInstalled.addListener(({ reason }) => reason === "update" && updated());
chrome.runtime.onStartup.addListener(() => cleanup.then(async () => chrome.storage.local.remove(await listed(UNSURE))));

async function act(a) {
  await cleanup;
  try {
    if (a.op === "open") {
      const made = actOpen(a);
      if (a.run != null) opening.set(a.run, made.catch(() => {}));
      return await made.finally(() => opening.get(a.run) && opening.delete(a.run));
    }
    if (a.op === "close") await opening.get(a.run);
    const r = runs.get(a.run);
    // A run a hand-off ended (its last tab went to the user) has nothing left to close.
    if (!r) return a.op === "close" ? {} : fail("tab_gone", "the action's tab is gone");
    lease(a.run, r);
    if (a.op === "close") {
      await endRun(a.run, a.keep);
      return {};
    }
    if (r.handed.has(a.tab)) return fail("tab_handed", "ssoxy handed this tab to the user, so it no longer drives it");
    if (!r.tabs.has(a.tab)) return fail("tab_gone", "the action's tab is gone");
    if (r.unguarded.has(a.tab) && GUARDED.has(a.op)) {
      r.unguarded.delete(a.tab);
      // The tab is the run's again: the hold's alarm must not close it mid-run.
      await Promise.all([guardTab(a.tab, r), unkeepTab(a.tab)]);
    }
    switch (a.op) {
      case "hold":
        return await actHold(r, a);
      case "goto":
        return await actGoto(r, a);
      case "read":
        return { page: await actRead(r, a.tab, a.frame, a.challenge) };
      case "url":
        return { url: await seen(a.tab) };
      case "frame":
        return await actFrame(a);
      case "aim":
        return await actAim(a, "aim");
      case "click":
        return await actClick(r, a);
    }
    return fail("unsupported", `unknown action op: ${a.op}`);
  } catch (e) {
    return fail("failed", e.message);
  }
}

async function actOpen(a) {
  const scope = (a.scope ?? []).map((p) => String(p).toLowerCase());
  if (!scope.length || scope.some((p) => !/^(\*\.)?[^*/:]+$/.test(p))) {
    return fail("bad_request", "an action needs the sites it may use, as hosts or *.domain");
  }
  const id = a.run == null ? null : Number(a.run);
  if (id != null && (!Number.isSafeInteger(id) || id < 1 || runs.has(id))) {
    return fail("bad_request", "the run id must be a positive integer that no open run has");
  }
  const tab = await makeTab({ url: "about:blank", active: false });
  const run = id ?? tab.id;
  const r = {
    scope,
    // `*.d` -> `d`: a rule's domains cover their subdomains.
    domains: scope.map((p) => p.replace(/^\*\./, "")),
    tabs: new Set([tab.id]),
    handed: new Set(),
    unguarded: new Set(),
    idle: Number(a.idle_ms) || IDLE_MS,
  };
  runs.set(run, r);
  try {
    await track(tab.id);
    await guardTab(tab.id, r);
    await guardTabless();
  } catch (e) {
    await endRun(run);
    throw e;
  }
  lease(run, r);
  await group(tab);
  return { run, tab: tab.id };
}

// The user answers a page of the run (a captcha, a sign-in) in tab `a.tab`: its rule goes, so they
// can follow the site on to another host, and the tab is kept as a page read's tab is, so that
// `ssoxy web` brings it to the front and looks at it (background.js `keptTab`). Reads of it still
// show nothing off the run's sites.
async function actHold(r, a) {
  await dnr.updateSessionRules({ removeRuleIds: [ruleOf(a.tab)] });
  r.unguarded.add(a.tab);
  await keepTab(a.tab);
  return { held: true };
}

function lease(id, r) {
  clearTimeout(r.timer);
  r.timer = setTimeout(() => endRun(id), r.idle);
}

// Ends run `id`: its tabs close, but `keep`, which stays open for the user, out of the group.
// The tabs go first, so none is left unguarded for a moment.
async function endRun(id, keep) {
  const r = runs.get(id);
  if (!r) return;
  runs.delete(id);
  clearTimeout(r.timer);
  await Promise.all([...r.tabs].filter((t) => t !== keep).map(closeTab));
  if (r.tabs.has(keep)) {
    await edit(() => chrome.tabs.ungroup(keep)).catch(() => {});
    // The user's now: no alarm of a hold closes it.
    unkeepTab(keep);
  }
  await dnr.updateSessionRules({ removeRuleIds: [...r.tabs].map(ruleOf) }).catch(() => {});
  await guardTabless().catch(() => {});
  await Promise.all([...r.tabs].map(untrack));
}

// When the host goes, so does every client that could still drive a run.
function endAll() {
  return Promise.all([...runs.keys()].map((id) => endRun(id)));
}

chrome.tabs.onRemoved.addListener((tab) => {
  for (const [id, r] of runs) {
    r.handed.delete(tab);
    if (!r.tabs.delete(tab)) continue;
    untrack(tab);
    dnr.updateSessionRules({ removeRuleIds: [ruleOf(tab)] }).catch(() => {});
    if (r.tabs.size === 0) endRun(id);
  }
});

function guardTab(tab, r) {
  const rule = {
    id: ruleOf(tab),
    priority: 1,
    action: { type: "block" },
    condition: { tabIds: [tab], resourceTypes: ["main_frame"], excludedRequestDomains: r.domains },
  };
  return dnr.updateSessionRules({ removeRuleIds: [rule.id], addRules: [rule] });
}

// While a click runs: a page that keeps the click from the hook (a listener of its own that stops
// it first) gets a tab Chrome opens, with no rule of its own. Its load starts on the run's sites,
// so block the top-level loads those start to other hosts, in tabs that weren't open when the
// click began: the user's own tabs are left alone. Returns the rule's id, for `dropClick`.
async function guardClick(r) {
  clickRule = clickRule >= 499 ? 2 : clickRule + 1;
  const before = (await chrome.tabs.query({})).map((t) => t.id);
  const rule = {
    id: clickRule,
    priority: 1,
    action: { type: "block" },
    condition: {
      resourceTypes: ["main_frame"],
      initiatorDomains: r.domains,
      excludedRequestDomains: r.domains,
      excludedTabIds: before,
    },
  };
  await dnr.updateSessionRules({ removeRuleIds: [rule.id], addRules: [rule] });
  return rule.id;
}
const dropClick = (id) => id && dnr.updateSessionRules({ removeRuleIds: [id] }).catch(() => {});

function guardTabless() {
  const domains = [...new Set([...runs.values()].flatMap((r) => r.domains))];
  const rule = {
    id: TABLESS_RULE,
    priority: 1,
    action: { type: "block" },
    condition: {
      // A worker passing a navigation on fetches it with no tab, but with the initiator of the
      // page that sent it: only requests the runs' sites start match, so another site's worker's
      // own requests, such as a background sync, are left alone (measured, tests/act.rs). The
      // runs' sites' own workers' requests to other hosts are blocked too.
      tabIds: [chrome.tabs.TAB_ID_NONE],
      initiatorDomains: domains,
      requestMethods: ["post", "put", "patch", "delete"],
      excludedRequestDomains: domains,
    },
  };
  return dnr.updateSessionRules({ removeRuleIds: [TABLESS_RULE], addRules: domains.length ? [rule] : [] });
}

// The tab's address, when this extension may see it (a site the user allowed), else null.
async function seen(tabId) {
  const tab = await chrome.tabs.get(tabId);
  return tab.url || tab.pendingUrl || null;
}

// Waits, at most `ms`, for tab `tabId` to leave `scope`'s sites: whether it still shows a web page
// on them then. An address this extension may not see is off them.
function stays(tabId, scope, ms) {
  return new Promise((ok) => {
    const done = (on) => {
      clearTimeout(timer);
      chrome.tabs.onUpdated.removeListener(updated);
      chrome.tabs.onRemoved.removeListener(removed);
      ok(on);
    };
    const look = () =>
      seen(tabId).then(
        (at) => (/^https?:/.test(at ?? "") && inScope(scope, at)) || done(false),
        () => done(false),
      );
    const updated = (id) => id === tabId && look();
    const removed = (id) => id === tabId && done(false);
    const timer = setTimeout(() => done(true), ms);
    chrome.tabs.onUpdated.addListener(updated);
    chrome.tabs.onRemoved.addListener(removed);
    look();
  });
}

// Starts `start` and waits for tab `tabId` to finish loading, at most `ms`. With `begun`, the
// load is already under way.
function loaded(tabId, start, ms = LOAD_MS, begun = false) {
  return new Promise((ok, no) => {
    const done = (e) => {
      clearTimeout(timer);
      chrome.tabs.onUpdated.removeListener(updated);
      chrome.tabs.onRemoved.removeListener(removed);
      e ? no(e) : ok();
    };
    const updated = (id, change) => {
      if (id !== tabId) return;
      if (change.status === "loading") begun = true;
      else if (begun && change.status === "complete") done();
    };
    const removed = (id) => id === tabId && done(Object.assign(new Error("the action's tab is gone"), { gone: true }));
    const timer = setTimeout(() => done(), ms);
    chrome.tabs.onUpdated.addListener(updated);
    chrome.tabs.onRemoved.addListener(removed);
    Promise.resolve().then(start).catch(done);
    // Already loading: it may have finished before the listener was there.
    if (begun) chrome.tabs.get(tabId).then((t) => t.status === "complete" && done(), done);
  });
}

async function actGoto(r, a) {
  const checked = await allowed(a.url, "pages", r.scope, true);
  if (checked.error) return checked;
  const u = checked.url;
  if (!inScope(r.scope, u.href)) return fail("out_of_scope", `${u.hostname} is not one of the action's sites`);
  await loaded(a.tab, () => edit(() => chrome.tabs.update(a.tab, { url: u.href })));
  return { page: await actRead(r, a.tab, null, a.challenge) };
}

// The page, or the frame `frame` of it with the page as `top`. A top page the guard stopped, or
// one this extension may not see or that is off the run's sites, reads as {blocked, url, html: ""}.
async function actRead(r, tab, frame, challenge) {
  const args = [challenge ?? ""];
  if (frame != null) {
    const page = await run({ tabId: tab, frameIds: [frame] }, readDoc, args);
    return { ...page, top: await actRead(r, tab, null, challenge) };
  }
  let page;
  try {
    page = await run({ tabId: tab, frameIds: [0] }, readDoc, args);
  } catch (e) {
    if (e.late) throw e;
    const at = await seen(tab);
    if (at && inScope(r.scope, at)) {
      // On the run's own sites: the page failed to load, which no step may read as empty.
      if (/error page|chrome-error/.test(e.message)) throw new Error(`${new URL(at).host} did not load`);
      throw e;
    }
    return { blocked: true, url: at, html: "", challenges: [] };
  }
  if (!inScope(r.scope, page.url)) return { blocked: true, url: page.url, html: "", challenges: [] };
  return page;
}

// A name a page sees (a message to a frame, a global): random, and nothing in it says ssoxy.
const randomKey = () => `_${crypto.randomUUID().replaceAll("-", "")}`;

// The id of the frame that the iframe `a.css` (its first match) shows. The extension can't ask
// the element (`runtime.getFrameId` isn't in content scripts): the page posts the frame a
// message, and the frame that got it says so. A frame still loading gets it once it is there.
async function actFrame(a) {
  const key = randomKey();
  const all = { tabId: a.tab, allFrames: true };
  const each = (func) =>
    chrome.scripting.executeScript({ target: all, func, args: [key], injectImmediately: true }).catch(() => []);
  for (const end = Date.now() + 5000; Date.now() < end; await sleep(200)) {
    await each((k) => addEventListener("message", (e) => e.data === k && (globalThis[k] = true)));
    const posted = await run({ tabId: a.tab, frameIds: [0] }, (css, k) => {
      const e = document.querySelector(css);
      if (!e) return { error: `no frame matches \`${css}\`` };
      if (!e.contentWindow) return { error: `\`${css}\` is not a frame` };
      e.contentWindow.postMessage(k, "*");
      return {};
    }, [a.css, key]);
    if (posted.error) return fail("frame_missing", posted.error);
    await sleep(100);
    const got = (await each((k) => globalThis[k] === true)).find((r) => r.result === true && r.frameId !== 0);
    if (got) return { frame: got.frameId };
  }
  return fail("frame_missing", `the frame \`${a.css}\` shows has not loaded, or is on a site the user didn't allow`);
}

// Aims at `a.target`, in frame `a.frame` when given, whose iframe `a.frame_css` locates in the
// top page. `mode` "aim" only aims; "click" aims again and clicks, unless what it would click no
// longer reads `a.text`.
async function actAim(a, mode) {
  const inFrame = a.frame != null;
  const top = { tabId: a.tab, frameIds: [0] };
  const frameAt = { origins: a.target.origins, css: a.frame_css, text: null };
  if (inFrame) {
    const v = await run(top, locate, [frameAt, "into"]);
    if (v.why) return v;
  }
  const here = { tabId: a.tab, frameIds: [inFrame ? a.frame : 0] };
  const v = await run(here, locate, [{ ...a.target, expect: a.text }, inFrame ? "aim" : mode]);
  if (v.why || !inFrame) return v;
  const p = await run(top, locate, [{ ...frameAt, x: v.x, y: v.y }, "point"]);
  if (p.why) return p;
  return mode === "click" ? await run(here, locate, [{ ...a.target, expect: a.text }, "click"]) : v;
}

async function actClick(r, a) {
  const here = { tabId: a.tab, frameIds: [a.frame ?? 0] };
  const key = randomKey();
  if (a.leaves) {
    // The hand-off to another site: this tab may leave the run's sites with this click only.
    const v = await actAim(a, "aim");
    if (v.why) return v;
    if (v.text !== a.text) return { why: "changed", text: v.text };
  }
  // A tab the page opens itself, not through the hook, has no rule of its own: it closes. Its
  // `openerTabId` is the window's active tab (Chrome 158), but it opens in the clicking tab's
  // group. A tab the user adds to the group from the tab strip has no opener, and one this
  // extension made (a run's, a page read's) isn't the page's.
  const { groupId } = await chrome.tabs.get(a.tab);
  const opened = [];
  const created = (t) =>
    (t.openerTabId === a.tab ||
      r.tabs.has(t.openerTabId) ||
      (groupId !== -1 && t.groupId === groupId && t.openerTabId != null)) &&
    opened.push(t.id);
  let rule = null;
  let unguarded = false;
  let hooked = false;
  try {
    chrome.tabs.onCreated.addListener(created);
    if (!a.leaves) rule = await guardClick(r);
    await run(here, hook, [key], RUN_MS, "MAIN");
    hooked = true;
    if (a.leaves) {
      unguarded = true;
      await dnr.updateSessionRules({ removeRuleIds: [ruleOf(a.tab)] });
    }
    const v = await actAim(a, "click");
    if (v.why) return v;
    let got = { urls: [] };
    const start = Date.now();
    while (!got.urls.length && Date.now() < start + (got.empty ? ADDRESS_MS : OPENS_MS)) {
      await sleep(100);
      const read = (k) => window[k] && { urls: window[k].urls, empty: window[k].empty };
      got = (await run(here, read, [key], RUN_MS, "MAIN").catch(() => null)) ?? got;
    }
    chrome.tabs.onCreated.removeListener(created);
    await Promise.allSettled([...making]);
    const native = opened.filter((t) => !made.has(t));
    await Promise.all(native.map(closeTab));
    await dropClick(rule);
    rule = null;
    if (native.length) return fail("tab_unguarded", "the page opened a tab ssoxy could not guard, so ssoxy closed it");
    if (runs.get(a.run) !== r) return fail("tab_gone", "the action's tab is gone");
    if (!got.urls.length) {
      // A hand-off that moved this tab: it is the user's from here, with no rule, out of the run
      // and the group.
      if (a.leaves) {
        unguarded = false;
        await handOff(a.run, r, a.tab);
      }
      // A hand-off whose tab is still on the run's sites once it had time to go (a dialog, a
      // click the page ignored).
      if (a.leaves) {
        const stayed = await stays(a.tab, r.scope, LEAVES_MS);
        return stayed ? { opened: null, stayed: true } : { opened: null };
      }
      // The click may have started a load in this tab: let it finish, as a new tab's would.
      if ((await chrome.tabs.get(a.tab)).status === "loading") await loaded(a.tab, null, LOAD_MS, true);
      return { opened: null };
    }
    // A hand-off that opens a tab hands that tab over, and this one stays the run's.
    if (unguarded) {
      await guardTab(a.tab, r);
      unguarded = false;
    }
    // The page gave the address, so it is checked as any other: a web page, and unless the click
    // hands off, on the run's sites and allowed. One that isn't opens nothing, and its host is not
    // listed in the popup: the page chose it, ssoxy didn't ask for it, and nothing waits for it.
    const url = got.urls[0];
    if (!/^https?:/.test(url)) return fail("not_a_web_page", `the page tried to open ${url}, which is not a web page`);
    if (!a.leaves && (!inScope(r.scope, url) || (await allowed(url, "pages", r.scope, false)).error)) {
      return { opened: null, blocked: true, url };
    }
    const tab = await makeTab({ url: "about:blank", active: false, openerTabId: a.tab });
    if (runs.get(a.run) !== r) {
      await closeTab(tab.id);
      return fail("tab_gone", "the action's tab is gone");
    }
    if (a.leaves) {
      // The hand-off's tab is the user's too.
      r.handed.add(tab.id);
    } else {
      r.tabs.add(tab.id);
      await track(tab.id);
      await guardTab(tab.id, r);
      await group(tab);
    }
    await loaded(tab.id, () => edit(() => chrome.tabs.update(tab.id, { url })));
    return { opened: tab.id };
  } finally {
    chrome.tabs.onCreated.removeListener(created);
    await dropClick(rule);
    // A refused or failed hand-off: this tab is the run's again.
    if (unguarded && runs.get(a.run) === r && r.tabs.has(a.tab)) await guardTab(a.tab, r).catch(() => {});
    // Pages the user may get keep their own `window.open` and links.
    if (hooked) await run(here, (k) => window[k]?.undo(), [key], RUN_MS, "MAIN").catch(() => {});
  }
}

// Gives the user tab `tab` of run `id`. A run left with no tab ends, so its rules don't wait for
// `idle_ms` (the tab-less rule would block the site's return from a 3-D Secure check).
async function handOff(id, r, tab) {
  r.tabs.delete(tab);
  r.handed.add(tab);
  await untrack(tab);
  await edit(() => chrome.tabs.ungroup(tab)).catch(() => {});
  if (r.tabs.size === 0) await endRun(id);
}

// Runs in the page's own world, before a click: `window.open` gives a stand-in window that hands
// its address to `window[key].urls`, as does a link that opens a new tab; `empty` says a window
// was opened without one yet. The extension opens them, then `undo` puts the page back.
function hook(key) {
  const open = window.open;
  const got = (window[key] = { urls: [], empty: false });
  const send = (u) => {
    try {
      got.urls.push(new URL(String(u), document.baseURI).href);
    } catch {}
  };
  const stub = () => {
    const loc = { assign: send, replace: send, set href(u) { send(u); } };
    const w = { closed: false, opener: null, close() { this.closed = true; }, focus() {}, blur() {} };
    Object.defineProperty(w, "location", { get: () => loc, set: send });
    return w;
  };
  window.open = (url) => {
    if (url && String(url) !== "about:blank") send(url);
    else got.empty = true;
    return stub();
  };
  const links = (e) => {
    // An SVG link's `target` and `href` are objects, so the attribute and `baseVal` are read.
    const to = (n) => n.href?.baseVal ?? n.href;
    const a = e.composedPath().find((n) => n.localName === "a" && n.getAttribute("target") === "_blank" && to(n));
    if (!a) return;
    e.preventDefault();
    send(to(a));
  };
  document.addEventListener("click", links, true);
  got.undo = () => {
    window.open = open;
    document.removeEventListener("click", links, true);
    delete window[key];
  };
}

// Runs in the page or frame: `{url, html, challenges}`, with what each open shadow root holds
// appended as a `div` of its own, and the shown elements `challenge` matches (sites keep a
// captcha ready, hidden).
function readDoc(challenge) {
  const shadows = [];
  const roots = [document];
  const walk = (root) => {
    for (const e of root.querySelectorAll("*")) {
      if (!e.shadowRoot) continue;
      roots.push(e.shadowRoot);
      shadows.push(`<div data-ssoxy-shadow>${e.shadowRoot.innerHTML}</div>`);
      walk(e.shadowRoot);
    }
  };
  walk(document);
  const shown = (e) =>
    e.checkVisibility({ opacityProperty: true, visibilityProperty: true }) &&
    ((r) => r.width > 0 && r.height > 0)(e.getBoundingClientRect());
  const what = (e) => {
    const src = e.getAttribute("src");
    if (src) {
      try {
        const u = new URL(src, location.href);
        return `${e.localName} ${u.host}${u.pathname}`;
      } catch {}
    }
    return e.localName + (e.id ? `#${e.id}` : "") + [...e.classList].slice(0, 2).map((c) => `.${c}`).join("");
  };
  const challenges = challenge ? roots.flatMap((r) => [...r.querySelectorAll(challenge)]).filter(shown).map(what) : [];
  return { url: location.href, html: document.documentElement.outerHTML + shadows.join(""), challenges };
}

// Runs in the page or frame. Locates `a`: on one of `a.origins`, the only element matching
// `a.css` whose text contains `a.text`, inside the row `a.row` while the rows still read as they
// did. Then, by `mode`: "into" scrolls it into view; "point" says where `a.x`, `a.y` of the frame
// it is lands in this page, if the frame is on top there; "aim" scrolls it into view and gives its
// centre, when a click there would hit it, and the text of what the click activates, with the
// text of each element `a.zero` matches; "click" aims, and clicks unless that text isn't
// `a.expect`.
function locate(a, mode) {
  const squash = (s) => (s ?? "").split(/[\s\u0085]+/).filter(Boolean).join(" ");
  const name = (n) => n.tagName.toLowerCase() + (n.id ? `#${n.id}` : "") + [...n.classList].slice(0, 2).map((c) => `.${c}`).join("");
  if (!a.origins.includes(location.origin)) return { why: "origin", url: location.href };
  let root = document;
  if (a.row) {
    const rows = document.querySelectorAll(a.row.each);
    if (rows.length !== a.row.count) return { why: "row" };
    root = rows[a.row.index];
    if (squash(root.textContent) !== a.row.text) return { why: "row" };
  }
  const all = [...root.querySelectorAll(a.css)].filter(
    (e) => a.text == null || squash(e.textContent).toLowerCase().includes(a.text),
  );
  if (all.length !== 1) return { why: "count", n: all.length };
  const e = all[0];
  if (mode === "point") {
    const r = e.getBoundingClientRect();
    const s = getComputedStyle(e);
    const x = r.left + e.clientLeft + parseFloat(s.paddingLeft) + a.x;
    const y = r.top + e.clientTop + parseFloat(s.paddingTop) + a.y;
    const hit = document.elementFromPoint(x, y);
    return hit === e ? { x, y } : { why: "covered", by: hit && name(hit) };
  }
  // "instant": under CSS `scroll-behavior: smooth` what follows would measure before the scroll has
  // moved, and a hidden tab never moves it.
  e.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
  if (mode === "into") return {};
  const r = e.getBoundingClientRect();
  if (r.width <= 0 || r.height <= 0) return { why: "hidden" };
  const x = r.left + r.width / 2;
  const y = r.top + r.height / 2;
  // The innermost element there, down through open shadow roots.
  let hit = document.elementFromPoint(x, y);
  while (hit?.shadowRoot) {
    const inner = hit.shadowRoot.elementFromPoint(x, y);
    if (!inner || inner === hit) break;
    hit = inner;
  }
  const within = (n) => {
    for (let p = n; p; p = p.parentNode ?? p.host) if (p === e) return true;
    return false;
  };
  if (!hit || !within(hit)) return { why: "covered", by: hit && name(hit) };
  const sel = "button,a,[role=button],input,summary,label";
  // Up the flat tree, as the click's events go: a slotted node's slot, then out of each shadow root.
  const up = (n) => {
    for (let p = n; p; p = p.assignedSlot ?? p.parentElement ?? p.getRootNode().host) if (p.matches(sel)) return p;
    return null;
  };
  const act = up(hit) ?? hit;
  const ctl = act.tagName === "LABEL" && act.control ? act.control : act;
  const words = (n) => [
    n.textContent,
    n.shadowRoot?.textContent,
    n.value,
    n.getAttribute("alt"),
    n.getAttribute("aria-label"),
    n.getAttribute("title"),
    ...[...n.querySelectorAll("img[alt]")].map((i) => i.getAttribute("alt")),
    ...(n.getAttribute("aria-labelledby") ?? "")
      .split(/\s+/)
      .filter(Boolean)
      .map((id) => document.getElementById(id)?.textContent),
    ...[...(n.labels ?? [])].map((l) => l.textContent),
  ];
  const said = [...new Set([ctl, act, hit, e])].flatMap(words);
  const totals = !a.zero
    ? []
    : [...document.querySelectorAll(a.zero.css)]
        .map((z) => squash(z.textContent))
        .filter((t) => a.zero.text == null || t.toLowerCase().includes(a.zero.text));
  const text = squash(said.filter((s) => typeof s === "string").join(" "));
  if (mode !== "click") return { x, y, totals, text };
  if (text !== a.expect) return { why: "changed", text };
  const at = { bubbles: true, cancelable: true, composed: true, clientX: x, clientY: y, button: 0 };
  const ptr = { ...at, pointerId: 1, pointerType: "mouse", isPrimary: true };
  hit.dispatchEvent(new PointerEvent("pointerdown", { ...ptr, buttons: 1 }));
  hit.dispatchEvent(new MouseEvent("mousedown", { ...at, buttons: 1 }));
  hit.dispatchEvent(new PointerEvent("pointerup", ptr));
  hit.dispatchEvent(new MouseEvent("mouseup", at));
  // An SVG element has no `click()`. The event follows a link around it as `click()` would.
  if (hit.click) hit.click();
  else hit.dispatchEvent(new MouseEvent("click", at));
  // Outlines what was clicked, after the events so the page's handlers don't see it, and only in a
  // tab the user is looking at: in a hidden one an animation
  // never finishes, and a page that waits on its animations would wait on. An animation, not a
  // style or a node, so a read, the layout and a hit test stay as they were
  // (docs/adr/0101-outline-what-is-clicked.md).
  if (document.visibilityState === "visible") {
    const color = "#1f6feb";
    const ring = { outline: `3px solid ${color}`, outlineOffset: "2px" };
    const to = matchMedia("(prefers-reduced-motion: reduce)").matches ? color : "transparent";
    act.animate([ring, { ...ring, outlineColor: to }], { duration: 1500, easing: "ease-in" });
  }
  return { x, y, totals, text };
}
