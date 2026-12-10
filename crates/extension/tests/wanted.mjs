// Runs the extension's wanted.js (the "Requested by ssoxy" list and the "allow once" marks, ADR 0049)
// against an in-memory storage area, for tests/wanted.rs. Exits non-zero, saying what failed.
import assert from "node:assert/strict";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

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

// Allow once: a mark lasts ONCE_MS, goes when taken away, and never touches other keys.
{
  const s = area();
  await W.mark(s, ["*://a.example/*", "*://b.example/*"], T);
  assert.deepEqual((await W.marks(s, T + 1000)).sort(), ["*://a.example/*", "*://b.example/*"]);
  await W.unmark(s, ["*://a.example/*"]);
  assert.deepEqual(await W.marks(s, T + 1000), ["*://b.example/*"]);
  assert.deepEqual(await W.marks(s, T + W.ONCE_MS), [], "a mark that ran out is not one");
  assert.equal(s.m.size, 0, "and is cleaned up");
}
console.log("ok");
