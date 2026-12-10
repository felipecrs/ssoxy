// Runs `inspect()` of the extension's background.js (docs/adr/0052-probe-a-page-by-structure.md)
// against a page that is a few fakes, and asserts what it reports and, above all, what it never
// does: no value of the page, a request's query, a JSON blob, a global or a cookie leaves it. For
// tests/inspect.rs. `inspect` runs in the page, so it uses nothing but the page's globals, and
// its text is cut out of the worker's file.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import assert from "node:assert/strict";

const code = readFileSync(join(import.meta.dirname, "..", "extension", "background.js"), "utf8").replace(/\r\n/g, "\n");
const from = code.indexOf("function inspect(");
assert.ok(from >= 0, "background.js has no inspect()");
const source = code.slice(from, code.indexOf("\n}\n", from) + 2);

const SITE = "https://shop.example";
const SECRET = "SECRET-VALUE";

// A page at SITE: its timing `entries`, JSON `scripts` ({id, type, text}), `globals` and `cookie`.
function page({ entries = [], scripts = [], globals = {}, cookie = "", path = null, body = null } = {}) {
  const window = {};
  for (const [k, v] of Object.entries(globals)) Object.defineProperty(window, k, { value: v, enumerable: true, configurable: true, writable: true });
  const env = {
    location: { origin: SITE },
    performance: { getEntriesByType: (t) => (t === "resource" ? entries : []) },
    document: {
      cookie,
      querySelectorAll: () => scripts.map((s) => ({ id: s.id ?? "", type: s.type ?? "application/json", textContent: s.text })),
    },
    window,
    URL,
  };
  const f = new Function(...Object.keys(env), `return (${source})`)(...Object.values(env));
  return f(path, body);
}

const entry = (name, initiatorType = "fetch", more = {}) => ({ name, initiatorType, duration: 12.4, responseStatus: 200, decodedBodySize: 1024, ...more });

// Requests: fetch and XHR listed by path and query NAMES; the values, the fragment and a
// password in the address are never in the answer.
let r = page({
  entries: [
    entry(`${SITE}/api/v4/search/search_items?by=relevancy&keyword=${SECRET}&limit=60&limit=61#frag-${SECRET}`),
    entry(`${SITE}/graphql`, "xmlhttprequest", { responseStatus: 0, decodedBodySize: 0, encodedBodySize: 0 }),
    entry(`https://user:${SECRET}@cdn.other.example/track/pixel?id=${SECRET}`, "fetch"),
    entry(`${SITE}/static/app.js`, "script"),
    entry(`${SITE}/static/b.js`, "script"),
    entry(`${SITE}/a.png`, "img"),
    entry(`${SITE}/page/data`, "fetch"),
  ],
});
assert.equal(r.resources_total, 7);
assert.deepEqual(r.other, { script: 2, img: 1 });
assert.deepEqual(r.resources[0], {
  url: "/api/v4/search/search_items?by=…&keyword=…&limit=…",
  kind: "fetch",
  ms: 12,
  status: 200,
  bytes: 1024,
  api: true,
});
// Nothing of a response the page may not see, and an XHR is called one.
assert.deepEqual(r.resources[1], { url: "/graphql", kind: "xhr", ms: 12, api: true });
// Another origin shows its host; the user name and password are gone.
assert.equal(r.resources[2].url, "https://cdn.other.example/track/pixel?id=…");
assert.equal(r.resources[2].api, undefined);
assert.equal(r.resources[3].api, undefined);
assert.equal(r.resources.length, 4);
assert.ok(!JSON.stringify(r).includes(SECRET));

// At most 60 requests are listed, and every one is counted.
r = page({ entries: Array.from({ length: 300 }, (_, i) => entry(`${SITE}/api/${i}`)) });
assert.equal(r.resources.length, 60);
assert.equal(r.resources_total, 300);

// A name that is no URL is left out, not an error.
r = page({ entries: [entry("not a url"), entry(`${SITE}/ok`)] });
assert.deepEqual(r.resources.map((x) => x.url), ["/ok"]);

// A JSON script: each path with its type, an array by its length and first element, a string by
// its length. No value.
r = page({
  scripts: [
    { id: "__NEXT_DATA__", text: JSON.stringify({ props: { pageProps: { items: [{ name: SECRET, price: 7836000, ok: true, tag: null }, { name: "second" }], token: SECRET } }, "a/b": 1 }) },
    { type: "application/ld+json", text: JSON.stringify([{ "@type": "ItemList", itemListElement: [] }]) },
    { text: "{broken" },
  ],
});
assert.equal(r.data.length, 3);
const next = r.data[0];
assert.deepEqual([next.source, next.name], ["script", "__NEXT_DATA__"]);
assert.deepEqual(next.shape, [
  "/ object(2)",
  "/props object(1)",
  "/props/pageProps object(2)",
  "/props/pageProps/items array(2)",
  "/props/pageProps/items/0 object(4)",
  "/props/pageProps/items/0/name string(12)",
  "/props/pageProps/items/0/price number",
  "/props/pageProps/items/0/ok boolean",
  "/props/pageProps/items/0/tag null",
  "/props/pageProps/token string(12)",
  "/a~1b number",
]);
assert.equal(r.data[1].name, "application/ld+json #2");
assert.deepEqual(r.data[1].shape.slice(0, 3), ["/ array(1)", "/0 object(2)", "/0/@type string(8)"]);
assert.equal(r.data[2].error, "not JSON");
assert.equal(r.data[2].shape, undefined);
assert.ok(!JSON.stringify(r).includes(SECRET));

// A script too big to read is not parsed.
r = page({ scripts: [{ id: "big", text: "x".repeat((8 << 20) + 1) }] });
assert.match(r.data[0].error, /over 8388608 characters/);

// Globals named __*: their shape, once. A script of the same id covers its global; devtools hooks
// and functions are no data.
let ran = false;
const withGetter = { fine: 1 };
Object.defineProperty(withGetter, "lazy", { enumerable: true, get() { ran = true; return SECRET; } });
const loop = { a: 1 };
loop.self = loop;
r = page({
  scripts: [{ id: "__NEXT_DATA__", text: "{}" }],
  globals: {
    __NEXT_DATA__: { shadowed: SECRET },
    __NUXT__: { state: { count: 3, list: [1, 2, 3] } },
    __REDUX_DEVTOOLS_EXTENSION__: { a: 1 },
    __REACT_DEVTOOLS_GLOBAL_HOOK__: { a: 1 },
    __fn__: () => 1,
    __text__: SECRET,
    __withGetter: withGetter,
    __loop: loop,
    __map: new Map([[1, SECRET]]),
    plain: { notDoubleUnderscore: 1 },
  },
});
assert.deepEqual(r.data.map((d) => d.name), ["__NEXT_DATA__", "__NUXT__", "__withGetter", "__loop", "__map"]);
assert.deepEqual(r.data[1].shape, ["/ object(1)", "/state object(2)", "/state/count number", "/state/list array(3)", "/state/list/0 number"]);
assert.deepEqual(r.data[2].shape, ["/ object(2)", "/fine number", "/lazy getter"]);
assert.equal(ran, false, "a getter of the page ran");
assert.deepEqual(r.data[3].shape, ["/ object(2)", "/a number", "/self cycle"]);
assert.deepEqual(r.data[4].shape, ["/ map"]);
assert.ok(!JSON.stringify(r).includes(SECRET));

// Bounded: deep, wide and long values are cut, and say so.
let deep = {};
let at = deep;
for (let i = 0; i < 20; i++) at = at.d = {};
r = page({ globals: { __deep: deep } });
assert.equal(r.data[0].shape.length, 7, "depth 6 and the root");
const wide = Object.fromEntries(Array.from({ length: 100 }, (_, i) => [`k${i}`, i]));
r = page({ globals: { __wide: wide } });
assert.equal(r.data[0].shape.length, 1 + 40 + 1);
assert.equal(r.data[0].shape.at(-1), "…");
r = page({ globals: { __long: { a: Array.from({ length: 1 }, () => Object.fromEntries(Array.from({ length: 40 }, (_, i) => [`b${i}`, { c: { d: { e: 1 } } }]))) } } });
assert.ok(r.data[0].shape.length <= 121);
// No more than 20 blobs.
r = page({ scripts: Array.from({ length: 50 }, (_, i) => ({ id: `s${i}`, text: "{}" })) });
assert.equal(r.data.length, 20);

// Cookies: names only, once each, at most 40.
r = page({ cookie: `session=${SECRET}; theme=dark; session=${SECRET}2; flag` });
assert.deepEqual(r.cookies, ["session", "theme", "flag"]);
assert.ok(!JSON.stringify(r).includes(SECRET));
assert.deepEqual(page({ cookie: "" }).cookies, []);
r = page({ cookie: Array.from({ length: 60 }, (_, i) => `c${i}=v`).join("; ") });
assert.equal(r.cookies.length, 40);

// What a request answered, as `replay` hands it over, comes back as its shape: no value, and a
// reason when there is none. It is listed before the page's globals, and does not count as a script.
r = page({ path: "/api/search", body: { text: JSON.stringify({ items: [{ name: SECRET, price: 7836000 }], total: 58 }) }, globals: { __NUXT__: { a: 1 } } });
assert.deepEqual(r.data[0], {
  source: "request",
  name: "/api/search",
  bytes: JSON.stringify({ items: [{ name: SECRET, price: 7836000 }], total: 58 }).length,
  shape: ["/ object(2)", "/items array(1)", "/items/0 object(2)", "/items/0/name string(12)", "/items/0/price number", "/total number"],
});
assert.equal(r.data[1].name, "__NUXT__");
assert.ok(!JSON.stringify(r).includes(SECRET));
r = page({ path: "/api/search", body: { error: "the page made no request to /api/search" } });
assert.deepEqual(r.data, [{ source: "request", name: "/api/search", error: "the page made no request to /api/search" }]);
const html = `<html>${SECRET}`;
r = page({ path: "/api/search", body: { text: html } });
assert.deepEqual(r.data, [{ source: "request", name: "/api/search", bytes: html.length, error: "not JSON" }]);
assert.ok(!JSON.stringify(r).includes(SECRET));
// Not asked: nothing of the kind.
assert.ok(!page({ path: null, body: null }).data.some((d) => d.source === "request"));

// A page with nothing to show answers empty lists.
r = page();
assert.deepEqual(r, { resources: [], resources_total: 0, other: {}, data: [], cookies: [] });

console.log("inspect ok");
