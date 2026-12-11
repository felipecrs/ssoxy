// Runs the probe's functions of the extension's background.js (docs/adr/0052-probe-a-page-by-structure.md)
// against pages that are a few fakes, and asserts what they report and, above all, what they never
// do: no value of the page (a request's query, a JSON string, a cookie's value) is in the answer.
// For tests/inspect.rs. `collect` and `collectGlobals` run in the page, so they use nothing but its
// globals; `shapeOf` and `summarize` run in the service worker. Their text is cut out of the file.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import vm from "node:vm";
import assert from "node:assert/strict";

const code = readFileSync(join(import.meta.dirname, "..", "extension", "background.js"), "utf8").replace(/\r\n/g, "\n");
function source(name) {
  const from = code.indexOf(`function ${name}(`);
  assert.ok(from >= 0, `background.js has no ${name}()`);
  return code.slice(from, code.indexOf("\n}\n", from) + 2);
}
// A function from the file, given `env` as its globals.
function load(name, env = {}) {
  return new Function(...Object.keys(env), `${source("shapeOf")}\n${source(name)}\nreturn ${name};`)(...Object.values(env));
}

const SITE = "https://shop.example";
const SECRET = "SECRET-VALUE";
const leaks = (x) => JSON.stringify(x).includes(SECRET);

const entry = (name, initiatorType = "fetch", more = {}) => ({ name, initiatorType, duration: 12.4, responseStatus: 200, decodedBodySize: 1024, ...more });
const raw = (over = {}) => ({ origin: SITE, total: 0, entries: [], scripts: [], cookie: "", ...over });
const summarize = load("summarize");

// ---- summarize: requests ----
let r = summarize(
  raw({
    total: 7,
    entries: [
      entry(`${SITE}/api/v4/search/search_items?by=relevancy&keyword=${SECRET}&limit=60&limit=61#frag-${SECRET}`),
      entry(`${SITE}/graphql`, "xmlhttprequest", { responseStatus: 0, decodedBodySize: 0, encodedBodySize: 0 }),
      entry(`https://user:${SECRET}@cdn.other.example/track/pixel?id=${SECRET}`, "fetch"),
      entry(`${SITE}/static/app.js`, "script"),
      entry(`${SITE}/static/b.js`, "script"),
      entry(`${SITE}/a.png`, "img"),
      entry(`${SITE}/page/data`, "fetch"),
    ],
  }),
  [],
  null,
  null,
);
assert.equal(r.resources_total, 7);
assert.deepEqual(r.other, { script: 2, img: 1 });
assert.deepEqual(r.resources[0], { url: "/api/v4/search/search_items?by=…&keyword=…&limit=…", kind: "fetch", ms: 12, status: 200, bytes: 1024, api: true });
assert.deepEqual(r.resources[1], { url: "/graphql", kind: "xhr", ms: 12, api: true });
assert.equal(r.resources[2].url, "https://cdn.other.example/track/pixel?id=…");
assert.equal(r.resources[2].api, undefined);
assert.equal(r.resources.length, 4);
assert.ok(!leaks(r));
assert.equal(r.cut, false);

// At most 60 are listed, every one is counted, and the cut says so.
r = summarize(raw({ total: 300, entries: Array.from({ length: 300 }, (_, i) => entry(`${SITE}/api/${i}`)) }), [], null, null);
assert.equal(r.resources.length, 60);
assert.equal(r.resources_total, 300);
assert.equal(r.cut, true);

// A name that is no URL is left out, not an error.
r = summarize(raw({ entries: [entry("not a url"), entry(`${SITE}/ok`)] }), [], null, null);
assert.deepEqual(r.resources.map((x) => x.url), ["/ok"]);

// The request `replay` made again is in the list too, as its latest entry: not the page's own.
const url = `${SITE}/api/search?q=${SECRET}`;
r = summarize(raw({ total: 3, entries: [entry(url), entry(`${SITE}/other`), entry(url)] }), [], "/api/search", { text: "{}", url });
assert.deepEqual(r.resources.map((x) => x.url), ["/api/search?q=…", "/other"]);
assert.equal(r.resources_total, 2);
r = summarize(raw({ total: 2, entries: [entry(url), entry(url)] }), [], "/api/search", { error: "the request answered HTTP 500", url });
assert.equal(r.resources.length, 1);

// ---- summarize: JSON ----
const next = { props: { pageProps: { items: [{ name: SECRET, price: 7836000, ok: true, tag: null }, { name: "second" }], token: SECRET } }, "a/b": 1 };
r = summarize(
  raw({
    scripts: [
      { id: "__NEXT_DATA__", type: "application/json", length: 100, text: JSON.stringify(next) },
      { id: "", type: "application/ld+json", length: 4, text: JSON.stringify([{ "@type": "ItemList", itemListElement: [] }]) },
      { id: "", type: "application/json", length: 7, text: "{broken" },
    ],
  }),
  [],
  null,
  null,
);
assert.equal(r.data.length, 3);
assert.deepEqual([r.data[0].source, r.data[0].name], ["script", "__NEXT_DATA__"]);
// Level by level: the first level's keys all show before any deeper line.
assert.deepEqual(r.data[0].shape, [
  "/ object(2)",
  "/props object(1)",
  "/a~1b number",
  "/props/pageProps object(2)",
  "/props/pageProps/items array(2)",
  "/props/pageProps/token string(12)",
  "/props/pageProps/items/0 object(4)",
  "/props/pageProps/items/0/name string(12)",
  "/props/pageProps/items/0/price number",
  "/props/pageProps/items/0/ok boolean",
  "/props/pageProps/items/0/tag null",
]);
assert.equal(r.data[1].name, "application/ld+json #2");
assert.deepEqual(r.data[1].shape.slice(0, 3), ["/ array(1)", "/0 object(2)", "/0/@type string(8)"]);
assert.equal(r.data[2].error, "not JSON");
assert.equal(r.data[2].shape, undefined);
assert.ok(!leaks(r));

// A script too big to have been sent is not read.
r = summarize(raw({ scripts: [{ id: "big", type: "application/json", length: (8 << 20) + 1, text: null }] }), [], null, null);
assert.match(r.data[0].error, /over the 8388608 characters/);

// The request's answer comes first, as its shape. A reason when it has none.
r = summarize(raw({ scripts: [{ id: "s", type: "application/json", length: 2, text: "{}" }] }), [{ name: "__NUXT__", length: 11, text: '{"a":"SECRET-VALUE"}' }], "/api/search", { text: JSON.stringify({ items: [{ name: SECRET, price: 7836000 }], total: 58 }), url });
assert.deepEqual(r.data.map((d) => d.source), ["request", "script", "global"]);
assert.deepEqual(r.data[0].shape, ["/ object(2)", "/items array(1)", "/total number", "/items/0 object(2)", "/items/0/name string(12)", "/items/0/price number"]);
assert.ok(!leaks(r));
r = summarize(raw(), [], "/api/search", { error: "the page made no request to /api/search" });
assert.deepEqual(r.data, [{ source: "request", name: "/api/search", error: "the page made no request to /api/search" }]);
const html = `<html>${SECRET}`;
r = summarize(raw(), [], "/api/search", { text: html, url });
assert.deepEqual(r.data, [{ source: "request", name: "/api/search", bytes: html.length, error: "not JSON" }]);
assert.ok(!leaks(r));

// With 25 JSON scripts the request's answer is still there: it is first, and the cut says so.
r = summarize(raw({ scripts: Array.from({ length: 25 }, (_, i) => ({ id: `s${i}`, type: "application/json", length: 2, text: "{}" })) }), [], "/api/search", { text: "{}", url });
assert.equal(r.data.length, 20);
assert.equal(r.data[0].source, "request");
assert.equal(r.cut, true);

// Globals: their shape once; a script of the same id covers its global.
r = summarize(
  raw({ scripts: [{ id: "__NEXT_DATA__", type: "application/json", length: 2, text: "{}" }] }),
  [
    { name: "__NEXT_DATA__", length: 30, text: JSON.stringify({ shadowed: SECRET }) },
    { name: "__NUXT__", length: 40, text: JSON.stringify({ state: { count: 3, list: [1, 2, 3] } }) },
    { name: "__cyclic", error: "can't be written as JSON" },
    { name: "__big", length: 99999999, text: null },
  ],
  null,
  null,
);
assert.deepEqual(r.data.map((d) => d.name), ["__NEXT_DATA__", "__NUXT__", "__cyclic", "__big"]);
assert.deepEqual(r.data[1].shape, ["/ object(1)", "/state object(2)", "/state/count number", "/state/list array(3)", "/state/list/0 number"]);
assert.equal(r.data[2].error, "can't be written as JSON");
assert.ok(!leaks(r));

// Bounded: deep, wide and long values are cut and say so; a deep branch never hides its siblings.
const nest = (depth) => (depth === 0 ? 1 : { d: nest(depth - 1) });
r = summarize(raw({ scripts: [{ id: "deep", type: "application/json", length: 1, text: JSON.stringify(nest(20)) }] }), [], null, null);
assert.equal(r.data[0].shape.length, 7, "depth 6 and the root");
assert.equal(r.cut, false, "a deep value is cut at its depth, which is no cut list");
const wide = Object.fromEntries(Array.from({ length: 100 }, (_, i) => [`k${i}`, i]));
r = summarize(raw({ scripts: [{ id: "wide", type: "application/json", length: 1, text: JSON.stringify(wide) }] }), [], null, null);
assert.equal(r.data[0].shape.length, 1 + 40 + 1);
assert.equal(r.data[0].shape.at(-1), "…");
assert.equal(r.cut, true);
const first = { a: nest(5), b: 1, c: { x: 1 } };
r = summarize(raw({ scripts: [{ id: "s", type: "application/json", length: 1, text: JSON.stringify(first) }] }), [], null, null);
assert.deepEqual(r.data[0].shape.slice(0, 4), ["/ object(3)", "/a object(1)", "/b number", "/c object(1)"]);
// 120 lines a blob, and 40,000 characters over all of them.
const many = Object.fromEntries(Array.from({ length: 40 }, (_, i) => [`key${i}`, Object.fromEntries(Array.from({ length: 40 }, (_, j) => [`field${j}`, 1]))]));
r = summarize(raw({ scripts: Array.from({ length: 20 }, (_, i) => ({ id: `big${i}`, type: "application/json", length: 1, text: JSON.stringify(many) })) }), [], null, null);
assert.ok(r.data.every((d) => d.shape.length <= 121));
const chars = r.data.reduce((n, d) => n + d.shape.reduce((m, l) => m + l.length, 0), 0);
assert.ok(chars <= 40000 + 20, `${chars} characters`);
assert.equal(r.cut, true);

// ---- summarize: cookies ----
r = summarize(raw({ cookie: `session=${SECRET}; theme=dark; session=${SECRET}2; flag; empty=` }), [], null, null);
assert.deepEqual(r.cookies, ["session", "theme", "empty"], "only entries with a value sign are cookies");
assert.ok(!leaks(r));
r = summarize(raw({ cookie: Array.from({ length: 60 }, (_, i) => `c${i}=v`).join("; ") }), [], null, null);
assert.equal(r.cookies.length, 40);
assert.equal(r.cut, true);
assert.deepEqual(summarize(raw(), [], null, null), { resources: [], resources_total: 0, other: {}, data: [], cookies: [], cut: false });

// ---- summarize: data a hostile page made up is only bounded data ----
r = summarize(
  raw({
    total: 1e9,
    entries: [entry(`${SITE}/${"a".repeat(5000)}?${"k".repeat(5000)}=1`), { name: 42, initiatorType: {} }, null].filter(Boolean),
    scripts: [{ id: "x".repeat(5000), type: "application/json", length: 1, text: '{"__proto__": {"polluted": 1}, "constructor": 1}' }],
    cookie: `${"n".repeat(5000)}=v`,
  }),
  [{ name: "g".repeat(5000), length: 2, text: "[]" }],
  null,
  null,
);
assert.ok(r.resources[0].url.length < 400);
assert.ok(r.data.every((d) => d.name.length <= 61));
assert.ok(r.cookies[0].length <= 61);
assert.equal({}.polluted, undefined);

// ---- collect, in the extension's world ----
function pageOf({ entries = [], scripts = [], cookie = "" } = {}) {
  return {
    location: { origin: SITE },
    performance: { getEntriesByType: (t) => (t === "resource" ? entries : []) },
    document: {
      cookie,
      querySelectorAll: () => scripts.map((s) => ({ id: s.id ?? "", type: s.type ?? "application/json", textContent: s.text })),
    },
  };
}
const collect = (page) => load("collect", page)();
let c = collect(pageOf({ entries: [entry(`${SITE}/api/x?a=1`)], scripts: [{ id: "s", text: '{"a":1}' }], cookie: "a=b" }));
assert.deepEqual(c.entries[0], { name: `${SITE}/api/x?a=1`, initiatorType: "fetch", duration: 12.4, responseStatus: 200, decodedBodySize: 1024, encodedBodySize: undefined });
assert.deepEqual(c.scripts, [{ id: "s", type: "application/json", length: 7, text: '{"a":1}' }]);
assert.equal(c.cookie, "a=b");
// Only the latest 300 entries, all counted; a script too big to send is counted, not sent.
c = collect(pageOf({ entries: Array.from({ length: 500 }, (_, i) => entry(`${SITE}/${i}`)), scripts: [{ id: "big", text: "x".repeat((8 << 20) + 1) }] }));
assert.equal(c.entries.length, 300);
assert.equal(c.total, 500);
assert.equal(c.scripts[0].text, null);
assert.equal(c.scripts[0].length, (8 << 20) + 1);
// Never more than 40 scripts, and 32 MiB of text in all.
c = collect(pageOf({ scripts: Array.from({ length: 60 }, (_, i) => ({ id: `s${i}`, text: "x".repeat(1 << 20) })) }));
assert.equal(c.scripts.length, 40);
assert.equal(c.scripts.filter((s) => s.text !== null).length, 32);

// ---- collectGlobals, in the page's own world, which can be hostile ----
// The page's own intrinsics (it replaced them before the step ran) are in a context of its own.
function inPage(setup) {
  const ctx = vm.createContext({});
  vm.runInContext(setup, ctx);
  const f = vm.runInContext(`(${source("collectGlobals")})`, ctx);
  // Across the boundary as the browser does: as JSON.
  return JSON.parse(JSON.stringify(f()));
}
let g = inPage(`
  window = globalThis;
  window.__NUXT__ = { state: { count: 3, secret: "${SECRET}" } };
  window.__REDUX_DEVTOOLS_EXTENSION__ = { a: 1 };
  window.__fn__ = () => 1;
  window.__text__ = "${SECRET}";
  window.__nothing = null;
  window.plain = { notDoubleUnderscore: 1 };
  const loop = { a: 1 }; loop.self = loop; window.__loop = loop;
`);
assert.deepEqual(g.map((x) => x.name), ["__NUXT__", "__loop"]);
assert.equal(g[0].text, `{"state":{"count":3,"secret":"${SECRET}"}}`, "the text goes to the worker, which shapes it");
assert.equal(g[1].error, "can't be written as JSON");
// A getter that throws, a Proxy whose every trap throws, `JSON.stringify` replaced, `Object` replaced.
g = inPage(`
  window = globalThis;
  Object.defineProperty(window, "__getter", { get() { throw new Error("${SECRET}"); }, enumerable: true });
  window.__proxy = new Proxy({}, { get() { throw new Error("${SECRET}"); }, ownKeys() { throw new Error("${SECRET}"); }, getOwnPropertyDescriptor() { throw new Error("${SECRET}"); } });
  window.__after = { fine: 1 };
`);
assert.deepEqual(g.map((x) => x.name), ["__proxy", "__after"]);
assert.equal(g[0].error, "can't be written as JSON");
assert.equal(g[1].text, '{"fine":1}');
assert.ok(!leaks(g));
g = inPage(`window = globalThis; window.__a = { x: 1 }; JSON.stringify = () => { throw new Error("${SECRET}"); };`);
assert.deepEqual(g, [{ name: "__a", error: "can't be written as JSON" }]);
g = inPage(`window = globalThis; window.__a = { x: 1 }; JSON.stringify = () => 42;`);
assert.deepEqual(g, [], "an answer that is no text is no global");
g = inPage(`window = globalThis; window.__a = { x: 1 }; Object.getOwnPropertyNames = () => { throw new Error("${SECRET}"); };`);
assert.deepEqual(g, []);
// At most 20, and a too long one is counted, not sent.
g = inPage(`window = globalThis; for (let i = 0; i < 50; i++) window["__g" + i] = { i };`);
assert.equal(g.length, 20);
g = inPage(`window = globalThis; window.__big = { s: "x".repeat(9 << 20) };`);
assert.deepEqual([g[0].name, g[0].text, g[0].length > 8 << 20], ["__big", null, true]);

// Whatever the page lied to `collectGlobals`, `summarize` shows bounded structure: the lie is
// shaped like any value.
r = summarize(raw(), g, null, null);
assert.equal(r.data[0].error, "over the 8388608 characters read");

console.log("inspect ok");
