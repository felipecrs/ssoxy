// Actions (docs/adr/0022-extension-actions.md): ssoxy-webtools drives tabs of this browser through
// `act` ops, one per host request ({id, act}). `open` starts a run: a tab in the ssoxy group whose
// top-level loads can't leave the run's sites. Each tab of a run has a declarativeNetRequest
// session rule that blocks its main_frame requests to any other host, redirects included; while a
// run is open, one more rule blocks POST/PUT/PATCH/DELETE without a tab (a service worker's
// fetch) to hosts outside every run's sites. A run ends with `close`, after `idle_ms` without an
// op, when its last tab closes, or when the host disconnects or this worker restarts; its rules
// go with it, and its tabs close unless one is handed to the user. Pages are read and clicked
// with chrome.scripting in the extension's own world; clicks are not trusted input, and a hook in
// the page's world hands this extension each tab a click would open, so it opens guarded.

// How long a run lives without an op: past a five-minute wait for the user.
const IDLE_MS = 6 * 60 * 1000;
// How long a click waits for the page to open a tab, and for the address of a window it opened
// empty: a hidden tab's timers run about once a second.
const OPENS_MS = 1000;
const ADDRESS_MS = 5000;
const TABLESS_RULE = 1;
const CLICK_RULE = 2;
const ruleOf = (tab) => tab + 10;
const dnr = chrome.declarativeNetRequest;

// Run id (its first tab's id) -> {scope, domains, tabs, idle, timer, leaves}.
const runs = new Map();
// The runs with a click under way.
const clicking = new Set();

// Each tab of a run has an alarm, `act:<tab id>`, a minute past the run's idle time. Alarms
// outlive this service worker, so a worker that stopped mid-run leaves a list of its tabs, which
// nobody drives any more: the next one closes them, and drops every rule.
const ACT = "act:";
const cleanup = (async () => {
  for (const { name } of await chrome.alarms.getAll()) {
    if (!name.startsWith(ACT)) continue;
    await closeTab(Number(name.slice(ACT.length)));
    await chrome.alarms.clear(name);
  }
  const old = await dnr.getSessionRules();
  await dnr.updateSessionRules({ removeRuleIds: old.map((r) => r.id) });
})().catch(() => {});

chrome.alarms.onAlarm.addListener(({ name }) => {
  if (!name.startsWith(ACT)) return;
  const tab = Number(name.slice(ACT.length));
  const id = [...runs].find(([, r]) => r.tabs.has(tab))?.[0];
  if (id != null) endRun(id);
  else closeTab(tab);
});

async function act(a) {
  await cleanup;
  try {
    if (a.op === "open") return await actOpen(a);
    const r = runs.get(a.run);
    if (!r) return { error: "the action's tab is gone" };
    lease(a.run, r);
    if (a.op === "close") {
      await endRun(a.run, a.keep);
      return {};
    }
    if (!r.tabs.has(a.tab)) return { error: "the action's tab is gone" };
    switch (a.op) {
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
    return { error: `unknown action op: ${a.op}` };
  } catch (e) {
    return { error: e.message };
  }
}

async function actOpen(a) {
  const scope = (a.scope ?? []).map((p) => String(p).toLowerCase());
  if (!scope.length || scope.some((p) => !/^(\*\.)?[^*/:]+$/.test(p))) {
    return { error: "an action needs the sites it may use, as hosts or *.domain" };
  }
  const tab = await edit(() => chrome.tabs.create({ url: "about:blank", active: false }));
  const r = {
    scope,
    // `*.d` -> `d`: a rule's domains cover their subdomains.
    domains: scope.map((p) => p.replace(/^\*\./, "")),
    tabs: new Set([tab.id]),
    idle: Number(a.idle_ms) || IDLE_MS,
  };
  runs.set(tab.id, r);
  try {
    await guardTab(tab.id, r);
    await guardTabless();
  } catch (e) {
    await endRun(tab.id);
    throw e;
  }
  lease(tab.id, r);
  await group(tab);
  return { run: tab.id, tab: tab.id };
}

function lease(id, r) {
  clearTimeout(r.timer);
  r.timer = setTimeout(() => endRun(id), r.idle);
  for (const tab of r.tabs) track(tab, r);
}
const track = (tab, r) => chrome.alarms.create(ACT + tab, { when: Date.now() + r.idle + 60000 });
const untrack = (tab) => chrome.alarms.clear(ACT + tab);

// Ends run `id`: its tabs close, but `keep`, which stays open for the user, out of the group.
// The tabs go first, so none is left unguarded for a moment.
async function endRun(id, keep) {
  const r = runs.get(id);
  if (!r) return;
  runs.delete(id);
  clearTimeout(r.timer);
  if (clicking.delete(r)) await guardClicks().catch(() => {});
  await Promise.all([...r.tabs].filter((t) => t !== keep).map(closeTab));
  if (r.tabs.has(keep)) await edit(() => chrome.tabs.ungroup(keep)).catch(() => {});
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

// While a run clicks: a page that keeps the click from the hook (a listener of its own that stops
// it first) gets a tab Chrome opens, with no rule of its own. Its load starts on the run's sites,
// so block top-level loads those start to other hosts, in any tab, for the click's few seconds.
function guardClicks() {
  const domains = [...new Set([...clicking].flatMap((r) => r.domains))];
  const rule = {
    id: CLICK_RULE,
    priority: 1,
    action: { type: "block" },
    condition: { resourceTypes: ["main_frame"], initiatorDomains: domains, excludedRequestDomains: domains },
  };
  return dnr.updateSessionRules({ removeRuleIds: [CLICK_RULE], addRules: domains.length ? [rule] : [] });
}

function guardTabless() {
  const domains = [...new Set([...runs.values()].flatMap((r) => r.domains))];
  const rule = {
    id: TABLESS_RULE,
    priority: 1,
    action: { type: "block" },
    condition: {
      tabIds: [chrome.tabs.TAB_ID_NONE],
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
    const removed = (id) => id === tabId && done(new Error("the action's tab is gone"));
    const timer = setTimeout(() => done(), ms);
    chrome.tabs.onUpdated.addListener(updated);
    chrome.tabs.onRemoved.addListener(removed);
    Promise.resolve().then(start).catch(done);
    // Already loading: it may have finished before the listener was there.
    if (begun) chrome.tabs.get(tabId).then((t) => t.status === "complete" && done(), done);
  });
}

async function actGoto(r, a) {
  const { url: u, error } = await allowed(a.url, "pages", r.scope);
  if (error) return { error };
  if (!inScope(r.scope, u.href)) return { error: `${u.hostname} is not one of the action's sites` };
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

// The id of the frame that the iframe `a.css` (its first match) shows. The extension can't ask
// the element (`runtime.getFrameId` isn't in content scripts): the page posts the frame a
// message, and the frame that got it says so. A frame still loading gets it once it is there.
async function actFrame(a) {
  const key = `ssoxy${crypto.randomUUID().replaceAll("-", "")}`;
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
    if (posted.error) return posted;
    await sleep(100);
    const got = (await each((k) => globalThis[k] === true)).find((r) => r.result === true && r.frameId !== 0);
    if (got) return { frame: got.frameId };
  }
  return { error: `the frame \`${a.css}\` shows has not loaded, or is on a site the user didn't allow` };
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
  const key = `ssoxy${crypto.randomUUID().replaceAll("-", "")}`;
  if (a.leaves) {
    // The hand-off to another site: this tab may leave the run's sites this once, so it is
    // unguarded only once the click is sure to go ahead.
    const v = await actAim(a, "aim");
    if (v.why) return v;
    if (v.text !== a.text) return { why: "changed", text: v.text };
    r.leaves = true;
    await dnr.updateSessionRules({ removeRuleIds: [ruleOf(a.tab)] });
  }
  await run(here, hook, [key], RUN_MS, "MAIN");
  // A tab the page opens itself, not through the hook, has no rule of its own: it closes. Its
  // `openerTabId` is the window's active tab (Chrome 158), but it opens in the clicking tab's
  // group.
  let native = null;
  const { groupId } = await chrome.tabs.get(a.tab);
  const created = (t) =>
    (t.openerTabId === a.tab || (groupId !== -1 && t.groupId === groupId)) && (native = t.id) && closeTab(t.id);
  chrome.tabs.onCreated.addListener(created);
  if (!a.leaves) {
    clicking.add(r);
    await guardClicks();
  }
  try {
    const v = await actAim(a, "click");
    if (v.why) return v;
    let got = { urls: [] };
    const start = Date.now();
    while (!got.urls.length && Date.now() < start + (got.empty ? ADDRESS_MS : OPENS_MS)) {
      await sleep(100);
      got = (await run(here, (k) => window[k], [key], RUN_MS, "MAIN").catch(() => null)) ?? got;
    }
    const { urls } = got;
    chrome.tabs.onCreated.removeListener(created);
    if (native != null) return { error: "the page opened a tab ssoxy could not guard, so ssoxy closed it" };
    if (!urls.length) {
      // The click may have started a load in this tab: let it finish, as a new tab's would.
      if ((await chrome.tabs.get(a.tab)).status === "loading") await loaded(a.tab, null, LOAD_MS, true);
      return { opened: null };
    }
    const tab = await edit(() => chrome.tabs.create({ url: "about:blank", active: false, openerTabId: a.tab }));
    r.tabs.add(tab.id);
    if (!r.leaves) await guardTab(tab.id, r);
    track(tab.id, r);
    await group(tab);
    await loaded(tab.id, () => edit(() => chrome.tabs.update(tab.id, { url: urls[0] })));
    return { opened: tab.id };
  } finally {
    chrome.tabs.onCreated.removeListener(created);
    if (clicking.delete(r)) await guardClicks().catch(() => {});
  }
}

// Runs in the page's own world, before a click: `window.open` gives a stand-in window that hands
// its address to `window[key].urls`, as does a link that opens a new tab; `empty` says a window
// was opened without one yet. The extension opens them.
function hook(key) {
  const got = (window[key] = { urls: [], empty: false });
  const send = (u) => {
    try {
      got.urls.push(new URL(String(u), location.href).href);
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
  document.addEventListener(
    "click",
    (e) => {
      const a = e.composedPath().find((n) => n.localName === "a" && n.target === "_blank" && n.href);
      if (!a) return;
      e.preventDefault();
      send(a.href);
    },
    true,
  );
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
  e.scrollIntoView({ block: "center", inline: "center" });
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
  hit.click();
  return { x, y, totals, text };
}
