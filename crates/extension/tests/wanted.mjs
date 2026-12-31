// Runs the extension's wanted.js (the "Requested by ssoxy" list, ADR 0049)
// against an in-memory storage area, and the worker (background.js, act.js) against a few fakes of
// chrome.* for what it puts in that list, for tests/wanted.rs. Exits non-zero, saying what failed.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import vm from "node:vm";

const dir = join(import.meta.dirname, "..", "extension");
await import(pathToFileURL(join(dir, "suffixes.js")));
await import(pathToFileURL(join(dir, "scopes.js")));
await import(pathToFileURL(join(dir, "wanted.js")));
const { covers } = globalThis.ssoxyScopes;
const W = globalThis.ssoxyWanted;

// storage.session, as far as wanted.js uses it.
const area = () => {
  const m = new Map();
  return {
    m,
    get: async () => Object.fromEntries(m),
    set: async (o) => Object.entries(o).forEach(([k, v]) => m.set(k, structuredClone(v))),
    remove: async (ks) => [].concat(ks).forEach((k) => m.delete(k)),
  };
};
const T = 1_700_000_000_000;
const hosts = async (s, now) => (await W.list(s, now)).map((e) => e.host);

// A host asked for is listed with the pattern the popup offers, newest first.
{
  const s = area();
  await W.ask(s, "a.example.org", "*.example.org", T);
  await W.ask(s, "taskwarrior.org", "taskwarrior.org", T + 1000);
  const list = await W.list(s, T + 2000);
  assert.deepEqual(list.map((e) => [e.host, e.allow, e.count]), [["taskwarrior.org", "taskwarrior.org", 1], ["a.example.org", "*.example.org", 1]]);
}

// The polls of one wait are one request; a later wait is another, and the first time is kept.
{
  const s = area();
  for (let i = 0; i < 100; i++) await W.ask(s, "x.example", "x.example", T + i * 2000);
  let [e] = await W.list(s, T + 200_000);
  assert.equal(e.count, 1);
  assert.equal(e.first, T);
  assert.equal(e.last, T + 99 * 2000);
  await W.ask(s, "x.example", "x.example", T + 99 * 2000 + W.GAP + 1);
  [e] = await W.list(s, T + 300_000);
  assert.equal(e.count, 2);
  assert.equal(e.first, T);
}

// A request is forgotten after a day, and what isn't one of ours is dropped.
{
  const s = area();
  await W.ask(s, "old.example", "old.example", T);
  await W.ask(s, "new.example", "new.example", T + W.DAY - 1);
  s.m.set("want:junk", { host: 5 });
  s.m.set("keep:7", true);
  assert.deepEqual(await hosts(s, T + W.DAY), ["new.example"]);
  assert.deepEqual([...s.m.keys()].sort(), ["keep:7", "want:new.example"], "only our own stale keys are removed");
}

// The list is short: the least recently asked goes when it is full, and asking again keeps a host.
{
  const s = area();
  for (let i = 0; i < W.MAX + 5; i++) await W.ask(s, `h${i}.example`, `h${i}.example`, T + i * 20_000);
  const list = await hosts(s, T + 1e6);
  assert.equal(list.length, W.MAX);
  assert.equal(list[0], `h${W.MAX + 4}.example`);
  assert.ok(!list.includes("h0.example"));
  await W.ask(s, `h6.example`, `h6.example`, T + 2e6);
  assert.equal((await hosts(s, T + 2e6)).length, W.MAX);
}

// An allowed pattern clears the hosts it covers, and only those.
{
  const s = area();
  await W.ask(s, "a.example.org", "*.example.org", T);
  await W.ask(s, "b.example.org", "*.example.org", T);
  await W.ask(s, "other.example", "other.example", T);
  await W.granted(s, ["*://*.example.org/*"], covers, T);
  assert.deepEqual(await hosts(s, T), ["other.example"]);
  await W.granted(s, ["*://other.example/*"], covers, T);
  assert.deepEqual(await hosts(s, T), []);
}

// A name that can't be a host is not kept.
{
  const s = area();
  await W.ask(s, "a".repeat(254) + ".example", "x.example", T);
  assert.deepEqual(await hosts(s, T), []);
}
// chrome.action, as far as `nudge` uses it: it records the badge and the title, and `openPopup` does
// what `opens` says (a browser that isn't the window in use rejects).
const action = (opens = () => true) => {
  const a = { badge: "", title: "", color: null, opened: 0, tried: 0 };
  return Object.assign(a, {
    setBadgeText: async ({ text }) => void (a.badge = text),
    setBadgeBackgroundColor: async ({ color }) => void (a.color = color),
    setTitle: async ({ title }) => void (a.title = title),
    openPopup: async () => {
      a.tried++;
      if (!opens()) throw new Error("Could not find an active browser window.");
      a.opened++;
    },
  });
};

// A wait ssoxy tells the user of brings the browser forward before the popup is tried, which the
// browser opens only in its active window (ADR 0103). Never without `prompt`, and no more often
// than the popup.
{
  const s = area();
  const a = action();
  const seen = [];
  a.openPopup = async () => void seen.push("popup");
  const forward = async () => void seen.push("forward");
  await W.ask(s, "a.example", "a.example", T);
  await W.nudge(s, a, false, T, forward);
  assert.deepEqual(seen, [], "no popup, no focus");
  await W.nudge(s, a, true, T, forward);
  assert.deepEqual(seen, ["forward", "popup"]);
  await W.nudge(s, a, true, T + 1000, forward);
  assert.equal(seen.length, 2, "one opened less than five minutes ago: the focus stays where it is");
  // A browser with no window to bring forward still tries the popup.
  await W.nudge(s, a, true, T + W.POPUP_GAP, async () => { throw new Error("No last-focused window"); });
  assert.equal(seen.at(-1), "popup");
}

// Neither a popup the browser refuses nor an allowed site gives the focus back before the gap is over.
{
  const s = area();
  const a = action(() => false);
  let taken = 0;
  const forward = async () => void taken++;
  await W.ask(s, "a.example", "a.example", T);
  await W.nudge(s, a, true, T, forward);
  await W.nudge(s, a, true, T + 2000, forward);
  await W.answered(s);
  await W.nudge(s, a, true, T + 4000, forward);
  assert.deepEqual([taken, a.tried], [1, 3], "the popup is still tried");
  await W.nudge(s, a, true, T + W.POPUP_GAP, forward);
  assert.equal(taken, 2);
}

// The badge counts the requests and goes with the last one, for every refusal; a title says it too.
{
  const s = area();
  const a = action();
  await W.ask(s, "a.example", "a.example", T);
  assert.equal(await W.nudge(s, a, false, T), false, "no popup unless ssoxy said it may");
  assert.deepEqual([a.badge, a.tried], ["1", 0]);
  assert.match(a.title, /1 site asked to be allowed/);
  assert.ok(a.color);
  await W.ask(s, "b.example", "b.example", T);
  await W.nudge(s, a, false, T);
  assert.equal(a.badge, "2");
  assert.match(a.title, /2 sites asked to be allowed/);
  await W.granted(s, ["*://a.example/*", "*://b.example/*"], covers, T);
  await W.nudge(s, a, true, T);
  assert.deepEqual([a.badge, a.title, a.tried], ["", "ssoxy", 0], "nothing waits: no badge, and no popup for nothing");
  // A request that went stale leaves the badge with the next look.
  await W.ask(s, "old.example", "old.example", T);
  await W.nudge(s, a, false, T);
  assert.equal(a.badge, "1");
  await W.nudge(s, a, false, T + W.DAY);
  assert.equal(a.badge, "");
}

// The popup opens once in POPUP_GAP, whatever the host, however many ask at once.
{
  const s = area();
  const a = action();
  await W.ask(s, "a.example", "a.example", T);
  await W.ask(s, "b.example", "b.example", T);
  assert.equal(await W.nudge(s, a, true, T), true);
  await W.ask(s, "c.example", "c.example", T + 1000);
  assert.equal(await W.nudge(s, a, true, T + 1000), false, "the popup lists c.example too: no second one");
  assert.equal(await W.nudge(s, a, true, T + W.POPUP_GAP - 1), false);
  assert.equal(a.opened, 1);
  assert.equal(a.badge, "3");
  assert.equal(await W.nudge(s, a, true, T + W.POPUP_GAP), true, "the next wait gets its own");
  assert.equal(a.opened, 2);
  // Three requests at the same moment try once: the time is written before the browser answers.
  const t = area();
  const b = action();
  await W.ask(t, "a.example", "a.example", T);
  assert.deepEqual(await Promise.all([1, 2, 3].map(() => W.nudge(t, b, true, T))), [true, false, false]);
  assert.equal(b.tried, 1);
}

// A browser that refuses (not the window in use, a popup open already) costs nothing: the next poll tries
// again, and the moment it accepts the popup opens, once. The diagnostics say what happened.
{
  const s = area();
  let inUse = false;
  const a = action(() => inUse);
  await W.ask(s, "a.example", "a.example", T);
  for (let i = 0; i < 5; i++) assert.equal(await W.nudge(s, a, true, T + i * 2000), false);
  assert.deepEqual([a.tried, a.opened, a.badge], [5, 0, "1"], "the badge shows while it can't open");
  assert.deepEqual(await W.diagnostics(s), [
    { text: "popup refused by the browser: Could not find an active browser window.", n: 5, at: T + 8000 },
  ]);
  assert.ok(!s.m.has(W.POPUP), "a refusal leaves no mark");
  assert.equal(await W.opened(s, 3000, T + 10_000), false);
  inUse = true;
  assert.equal(await W.nudge(s, a, true, T + 10_000), true);
  assert.equal((await W.diagnostics(s)).at(-1).text, "popup opened");
  assert.equal(await W.opened(s, 3000, T + 11_000), true, "the popup can tell it was opened for ssoxy");
  assert.equal(await W.opened(s, 3000, T + 13_000), false, "and not minutes later, when the user opens it");
  assert.equal(await W.nudge(s, a, true, T + 12_000), false);
  assert.equal((await W.diagnostics(s)).at(-1).text, "no popup: one opened less than five minutes ago");
  // A refusal after an earlier opening (older than POPUP_GAP, or it wouldn't have tried) leaves no
  // mark either, and a grant that ran while the browser was answering is not undone by it.
  const t = area();
  const b = action(() => !b.opened);
  await W.ask(t, "a.example", "a.example", T);
  await W.nudge(t, b, true, T);
  await W.nudge(t, b, true, T + W.POPUP_GAP);
  assert.ok(!t.m.has(W.POPUP));
  const u = area();
  let refuse;
  const c = action();
  c.openPopup = () => new Promise((_, no) => (refuse = no));
  await W.ask(u, "a.example", "a.example", T);
  const pending = W.nudge(u, c, true, T);
  while (!refuse) await new Promise((r) => setTimeout(r, 1));
  await W.answered(u);
  refuse(new Error("no window"));
  await pending;
  assert.ok(!u.m.has(W.POPUP), "answered() and a refusal both end with no limit");
  c.openPopup = async () => {};
  assert.equal(await W.nudge(u, c, true, T + 1000), true, "so the next request opens it at once");
}

// A popup that is not a function (an old Chrome) is a refusal too, and says so.
{
  const s = area();
  const a = action();
  delete a.openPopup;
  await W.ask(s, "a.example", "a.example", T);
  assert.equal(await W.nudge(s, a, true, T), false);
  assert.equal(a.badge, "1");
  assert.match((await W.diagnostics(s)).at(-1).text, /^popup refused by the browser: .*openPopup/);
}

// Without `prompt` only the badge shows, and the diagnostics say that ssoxy didn't ask.
{
  const s = area();
  const a = action();
  await W.ask(s, "a.example", "a.example", T);
  await W.nudge(s, a, false, T);
  await W.nudge(s, a, false, T + 2000);
  assert.deepEqual([a.tried, a.badge], [0, "1"]);
  const [d, ...more] = await W.diagnostics(s);
  assert.match(d.text, /^badge only: ssoxy didn't ask for the popup/);
  assert.deepEqual([d.n, more.length], [2, 0]);
  // A refresh of the badge (the alarm, a grant) writes no note over the request's: "badge only" says
  // that ssoxy didn't ask, which a refresh can't know.
  const u = area();
  const b = action();
  await W.ask(u, "a.example", "a.example", T);
  await W.nudge(u, b, true, T);
  await W.nudge(u, b, undefined, T + 60_000);
  await W.nudge(u, b, undefined, T + 120_000);
  assert.deepEqual((await W.diagnostics(u)).map((x) => x.text), ["popup opened"]);
  assert.equal(b.badge, "1", "the refresh still draws the badge");
  // Nothing waits, nothing to report.
  await W.granted(s, ["*://a.example/*"], covers, T);
  const t = area();
  await W.nudge(t, action(), true, T);
  assert.deepEqual(await W.diagnostics(t), []);
}

// The user's grant is an answer: the next request may open the popup at once, so a second site isn't
// left to the badge for five minutes. Without a grant it still waits.
{
  const s = area();
  const a = action();
  await W.ask(s, "gmail.example", "gmail.example", T);
  assert.equal(await W.nudge(s, a, true, T), true);
  await W.ask(s, "calendar.example", "calendar.example", T + 5000);
  assert.equal(await W.nudge(s, a, true, T + 5000), false, "nobody answered yet");
  await W.granted(s, ["*://gmail.example/*"], covers, T + 8000);
  await W.answered(s);
  assert.equal(await W.nudge(s, a, true, T + 9000), true, "gmail was allowed: calendar may open it again");
  assert.equal(a.opened, 2);
}

// Only the last eight notes are kept.
{
  const s = area();
  const a = action(() => false);
  await W.ask(s, "a.example", "a.example", T);
  for (let i = 0; i < 20; i++) {
    a.openPopup = async () => { throw new Error(`refusal ${i}`); };
    await W.nudge(s, a, true, T + i);
  }
  const notes = await W.diagnostics(s);
  assert.equal(notes.length, 8);
  assert.match(notes.at(-1).text, /refusal 19$/);
}

// The list is what ssoxy asked for. A page that opens an address on the run's sites that the user
// didn't allow (a click on its link) stops there and lists nothing: any page on an allowed site
// could otherwise put a host in the popup, to be taken in by "Allow all". A page ssoxy asked for
// itself (`goto`) is listed. The real background.js and act.js run in a context whose `chrome` is
// a few fakes, and anything else does nothing.
{
  const session = area();
  const stub = (own = {}) =>
    new Proxy(() => {}, {
      get: (_, k) => (k in own ? own[k] : k === "then" || typeof k === "symbol" ? undefined : stub()),
      apply: () => undefined,
    });
  const LINK = "http://sub.a.test/pay";
  // What the worker posts to the host.
  const sent = [];
  const port = stub({ postMessage: (m) => sent.push(m) });
  // What `settle`'s looks at a page find, one each.
  const probes = [];
  // The patterns the user allowed, and the windows brought forward.
  let granted = [];
  const focused = [];
  const chrome = stub({
    runtime: stub({ getURL: (p) => `chrome-extension://x/${p}`, getManifest: () => ({ version: "0.0.1" }), connectNative: () => port }),
    storage: stub({ session, local: area() }),
    permissions: stub({ contains: async () => granted.length > 0, getAll: async () => ({ origins: granted }) }),
    windows: stub({ getLastFocused: async () => ({ id: 3 }), update: async (id, o) => void focused.push([id, o.focused]) }),
    declarativeNetRequest: stub({ getSessionRules: async () => [], updateSessionRules: async () => {} }),
    tabs: stub({ TAB_ID_NONE: -1, get: async (id) => ({ id, groupId: -1 }), query: async () => [] }),
    // What the click's scripts answer in the page: the link is there, and it opens LINK.
    scripting: stub({
      executeScript: async ({ func }) => [
        { result: func.name === "locate" ? { x: 1, y: 1, totals: [], text: "go" } : func.name === "read" ? { urls: [LINK], empty: false } : func.name === "probe" ? probes.shift() : undefined },
      ],
    }),
  });
  const ctx = vm.createContext({
    chrome,
    URL,
    console,
    crypto,
    navigator: {},
    // A run's idle timer (an hour here) must not keep node running.
    setTimeout: (f, ms) => (ms >= 3_600_000 ? setTimeout(f, ms).unref() : setTimeout(f, ms)),
    clearTimeout,
    importScripts: (...names) => names.forEach((n) => vm.runInContext(readFileSync(join(dir, n), "utf8"), ctx, { filename: n })),
  });
  vm.runInContext(readFileSync(join(dir, "background.js"), "utf8"), ctx, { filename: "background.js" });
  // A run on a.test and its subdomains with one tab, as `open` makes it.
  vm.runInContext(
    `runs.set(1, { scope: ["a.test", "*.a.test"], domains: ["a.test"], tabs: new Set([7]), handed: new Set(), unguarded: new Set(), idle: 3_600_000 })`,
    ctx,
  );
  const plain = (x) => JSON.parse(JSON.stringify(x));

  const click = { op: "click", run: 1, tab: 7, text: "go", target: { origins: ["http://a.test"], css: "a", text: "go" } };
  assert.deepEqual(plain(await ctx.act(click)), { opened: null, blocked: true, url: LINK }, "the click opens nothing");
  assert.deepEqual(await hosts(session, Date.now()), [], "a host the page chose is not listed");

  const goto = await ctx.act({ op: "goto", run: 1, tab: 7, url: "http://sub.a.test/start" });
  assert.equal(goto.code, "site_not_allowed");
  assert.deepEqual(plain(await W.list(session)).map((e) => [e.host, e.allow]), [["sub.a.test", "*.a.test"]], "a host ssoxy asked for is");

  // A caller that says nothing about whether ssoxy asked is a page's choice: it lists nothing.
  assert.equal((await ctx.allowed("http://other.a.test/", "pages", ["a.test", "*.a.test"])).code, "site_not_allowed");
  assert.deepEqual((await W.list(session)).map((e) => e.host), ["sub.a.test"], "the default is not asked");

  // A name with a `*` is a pattern, not a host: `new URL("https://*/").hostname` is `*`, and a row for
  // it would ask for every site. Nothing is listed for it.
  for (const url of ["https://*/", "https://*.a.test/"]) assert.equal((await ctx.answer(url)).code, "invalid_url", url);
  assert.deepEqual((await W.list(session)).map((e) => e.host), ["sub.a.test"]);

  // An answer over what the host takes would end the host, and every run with it: it is an error for
  // its request, whose text gives the real size and limit, and one of the limit's own size goes as it
  // is. The size is that of the whole message, so the page's share is what is left of the limit.
  const max = vm.runInContext("MAX_ANSWER", ctx);
  const room = max - JSON.stringify({ page: { html: "" }, type: "read", id: 5 }).length;
  const before = sent.length;
  ctx.reply(5, { page: { html: "x".repeat(room) } }, "read");
  ctx.reply(6, { page: { html: "x".repeat(room + 1) } }, "read");
  ctx.reply(7, { page: { html: "x" } }, "read");
  const [atLimit, over, small] = plain(sent.slice(before));
  assert.deepEqual([atLimit.type, atLimit.id], ["read", 5], "an answer of the limit's own size goes as it is");
  assert.equal(atLimit.page.html.length, room);
  assert.deepEqual(over, { type: "error", id: 6, code: "too_large", error: `the answer is ${max + 1} characters, more than the ${max} that ssoxy takes` });
  assert.deepEqual(small, { type: "read", id: 7, page: { html: "x" } });

  // The other two callers carry a URL of ssoxy's own request and list its host: the cookies of one
  // host and the page of another, so that either losing its `true` shows.
  const listed = async () => plain(await W.list(session)).map((e) => [e.host, e.allow]).sort();
  assert.equal((await ctx.answer("http://c.a.test/")).code, "site_not_allowed");
  assert.deepEqual(await listed(), [["c.a.test", "c.a.test"], ["sub.a.test", "*.a.test"]], "cookies list their host");
  assert.equal((await ctx.readPage("http://r.a.test/", { scope: ["a.test", "*.a.test"] })).code, "site_not_allowed");
  assert.deepEqual(await listed(), [["c.a.test", "c.a.test"], ["r.a.test", "*.a.test"], ["sub.a.test", "*.a.test"]], "a read lists its host");
  // The look ssoxy makes before it tries a page with no session lists nothing (ADR 0094).
  assert.equal((await ctx.readPage("http://q.a.test/", { scope: ["a.test", "*.a.test"], listed: false })).code, "site_not_allowed");
  assert.ok(!(await listed()).some(([host]) => host === "q.a.test"));
  // `status`'s look (`ssoxy_extension::permitted`) is a read of a tab the worker doesn't keep: past
  // the permission check it says the tab is gone, and opens none.
  granted = ["*://s.a.test/*"];
  assert.equal((await ctx.readPage("http://s.a.test/", { tab: 0, listed: false })).code, "tab_gone");
  granted = [];

  // What the host says of an update is kept for the popup (ADR 0079): the version ssoxy needs, when
  // it says one; nothing, or anything that isn't a version, is no update.
  const hostAfter = async (msg) => (await ctx.onMessage({ type: "ready", protocol: 2, version: "0.13.0", ...msg }), plain(vm.runInContext("host", ctx)));
  assert.deepEqual(await hostAfter({ update_extension: "0.13.0" }), { protocol: 2, version: "0.13.0", update: "0.13.0" });
  assert.deepEqual(await hostAfter({}), { protocol: 2, version: "0.13.0", update: null });
  assert.deepEqual(await hostAfter({ update_extension: 5 }), { protocol: 2, version: "0.13.0", update: null });

  // `front` on a refused request brings the browser forward; without it the popup alone is tried.
  const asked = async (msg) => {
    await session.remove(W.POPUP);
    await ctx.request({ type: "cookies", url: "http://c.a.test/", prompt: true, ...msg });
    await new Promise((r) => setTimeout(r, 20));
    return focused.splice(0);
  };
  assert.deepEqual(await asked({}), []);
  assert.deepEqual(await asked({ front: true }), [[3, true]]);

  // A response that isn't HTML is read once it is parsed: a slow JSON one comes in parts.
  probes.push({ html: false, parsed: false, len: 5 }, { html: false, parsed: true, len: 9 });
  assert.equal(await ctx.settle(7, null, [], { look: async () => {} }, Date.now() + 5000), false);
  assert.deepEqual(probes, [], "it looked until the document was parsed");
}
console.log("ok");
