// Runs `replay()` of the extension's background.js (docs/adr/0048-replay-the-pages-own-request.md)
// against a page that is a few fakes, and asserts what it does: which request it calls again, and
// that it never calls one of another origin or kind. For tests/replay.rs. `replay` runs in the
// page, so it uses nothing but the page's globals, and its text is cut out of the worker's file.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import assert from "node:assert/strict";

const code = readFileSync(join(import.meta.dirname, "..", "extension", "background.js"), "utf8").replace(/\r\n/g, "\n");
const from = code.indexOf("async function replay(");
assert.ok(from >= 0, "background.js has no replay()");
const source = code.slice(from, code.indexOf("\n}\n", from) + 2);

// A page at `origin` whose resource timing holds `entries` ({name, initiatorType}); `answer` is what
// its fetch says. `calls` holds every URL fetched, with its options.
function run(origin, entries, path, { answer = { ok: true, status: 200, text: '{"items":[1]}' }, wait = 50, later } = {}) {
  const calls = [];
  const list = [...entries];
  const page = {
    location: { origin },
    performance: { getEntriesByType: (t) => (t === "resource" ? [...list] : []) },
    fetch: async (url, init) => {
      calls.push([url, init]);
      if (answer instanceof Error) throw answer;
      return { ok: answer.ok, status: answer.status, url: answer.url ?? url, text: async () => answer.text };
    },
    AbortSignal,
    URL,
    setTimeout,
  };
  // The request the page makes while `replay` waits for it.
  if (later) setTimeout(() => list.push(later), 20);
  const f = new Function(...Object.keys(page), `return (${source})`)(...Object.values(page));
  return f(path, wait, 1000).then((got) => ({ got, calls }));
}

const SITE = "https://shop.example";
const api = (name, initiatorType = "fetch") => ({ name: `${SITE}${name}`, initiatorType });

// The page's own request is called again with its credentials, whole URL and query included.
let r = await run(SITE, [api("/api/v4/search/search_items?keyword=mouse&limit=60")], "/api/v4/search/search_items");
// It says which URL it called, for `probe` to leave its own call out of the page's requests.
assert.deepEqual(r.got, { text: '{"items":[1]}', url: `${SITE}/api/v4/search/search_items?keyword=mouse&limit=60` });
assert.equal(r.calls.length, 1);
assert.equal(r.calls[0][0], `${SITE}/api/v4/search/search_items?keyword=mouse&limit=60`);
assert.equal(r.calls[0][1].credentials, "include");

// The latest of several is the one replayed, and XHR counts as the page's own request.
r = await run(SITE, [api("/api/search?q=old", "xmlhttprequest"), api("/api/search?q=new", "fetch")], "/api/search");
assert.equal(r.calls[0][0], `${SITE}/api/search?q=new`);
r = await run(SITE, [api("/api/search?q=old", "xmlhttprequest")], "/api/search");
assert.equal(r.calls[0][0], `${SITE}/api/search?q=old`);

// Another origin is never called, even with the right path: the page's cookies would go to it.
r = await run(SITE, [{ name: "https://evil.example/api/search?q=x", initiatorType: "fetch" }], "/api/search");
assert.match(r.got.error, /no request/);
assert.equal(r.calls.length, 0);
// A look-alike origin (same host, other port or scheme) is another origin too.
for (const name of ["https://shop.example:8443/api/search", "http://shop.example/api/search", "https://shop.example.evil/api/search"]) {
  r = await run(SITE, [{ name, initiatorType: "fetch" }], "/api/search");
  assert.equal(r.calls.length, 0, name);
}

// Not what the page loaded as an image, a script or a link, and not a path that merely holds the
// text: the path ends with it.
for (const e of [api("/api/search", "img"), api("/api/search", "script"), api("/api/search", "link"), api("/api/search/more", "fetch")]) {
  r = await run(SITE, [e], "/api/search");
  assert.equal(r.calls.length, 0, JSON.stringify(e));
}
r = await run(SITE, [api("/v2/api/search")], "/api/search");
assert.equal(r.calls.length, 1);

// A path that is no path: nothing is looked up or fetched.
for (const bad of ["api/search", "//evil.example/api", "", null, undefined, 5]) {
  r = await run(SITE, [api("/api/search")], bad);
  assert.equal(r.got.error, "the path must start with a single /", String(bad));
  assert.equal(r.calls.length, 0);
}

// A request the page makes after the call starts is waited for, up to `ms`.
r = await run(SITE, [], "/api/search", { later: api("/api/search?q=x"), wait: 1000 });
assert.equal(r.got.text, '{"items":[1]}');
r = await run(SITE, [], "/api/search", { wait: 10 });
assert.match(r.got.error, /no request to \/api\/search/);

// The wait is the one asked for, never more: nothing to find ends at it, and the answer is quick.
{
  const t = Date.now();
  r = await run(SITE, [], "/api/search", { wait: 300 });
  assert.match(r.got.error, /no request/);
  assert.ok(Date.now() - t < 1500, `waited ${Date.now() - t} ms`);
}

// An answer that came from another origin (a redirect led away) is not the page's own.
r = await run(SITE, [api("/api/search")], "/api/search", { answer: { ok: true, status: 200, text: "{}", url: "https://evil.example/x" } });
assert.match(r.got.error, /another origin/);
assert.equal(r.got.text, undefined);
// One with no address (a cached or synthetic response) is taken as it is.
r = await run(SITE, [api("/api/search")], "/api/search", { answer: { ok: true, status: 200, text: "{}", url: "" } });
assert.equal(r.got.text, "{}");

// What goes wrong is said, never thrown: a refusal, a failure, a body past the cap.
r = await run(SITE, [api("/api/search")], "/api/search", { answer: { ok: false, status: 403, text: "" } });
assert.match(r.got.error, /HTTP 403/);
r = await run(SITE, [api("/api/search")], "/api/search", { answer: new TypeError("Failed to fetch") });
assert.match(r.got.error, /Failed to fetch/);
r = await run(SITE, [api("/api/search")], "/api/search", { answer: { ok: true, status: 200, text: "x".repeat((4 << 20) + 1) } });
assert.match(r.got.error, /over 4194304 characters/);
r = await run(SITE, [api("/api/search")], "/api/search", { answer: { ok: true, status: 200, text: "x".repeat(4 << 20) } });
assert.equal(r.got.text.length, 4 << 20);

console.log("ok");
