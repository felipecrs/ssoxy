// Runs the extension's sites.js `connection()` and `statusLine()` (what the popup and the welcome page
// say about ssoxy: connected, which versions, and when to update, ADR 0079) and welcome.js (which asks
// again only while ssoxy isn't connected) against a fake of the DOM that only keeps text, for
// tests/connection.rs. Exits non-zero, saying what failed.
import assert from "node:assert/strict";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const dir = join(import.meta.dirname, "..", "extension");
const text = (el) => (typeof el === "string" ? el : el.kids.map(text).join(" "));
const elements = {};
globalThis.document = {
  createElement: (tag) => ({ tag, kids: [], append(...k) { this.kids.push(...k); }, get textContent() { return text(this); } }),
  getElementById: (id) => (elements[id] ??= { kids: [], replaceChildren(...k) { this.kids = k; }, classList: { toggle() {} } }),
};
globalThis.chrome = { runtime: { getManifest: () => ({ version: "0.12.1" }) } };
for (const f of ["suffixes.js", "scopes.js", "wanted.js"]) await import(pathToFileURL(join(dir, f)));
const { connection, statusLine } = await import(pathToFileURL(join(dir, "sites.js")));

const shown = (reply) => text(statusLine(connection(reply, "Then click the ssoxy icon again.")));
const ready = (host) => ({ status: "ready", host, browser: "chrome", name: "chrome", protocol: 2, needs: "0.11.0" });

// Connected: the version of the ssoxy that answered is in the title, and none is made up.
assert.equal(connection(ready({ protocol: 2, version: "0.13.0", update: null })).title, "Connected to ssoxy v0.13.0");
assert.equal(connection(ready({ protocol: 2, version: "0.13.0", update: null })).state, "ok");
assert.equal(connection(ready(null)).title, "Connected", "an answer with no host says no version");
assert.equal(connection(ready({ protocol: 2, version: null, update: null })).title, "Connected");
assert.equal(connection(ready({ protocol: 2, version: "0.13.0" })).state, "ok", "a host that says nothing of an update needs none");

// Older than ssoxy needs: both versions, what to update to, and how, still connected.
const old = connection(ready({ protocol: 2, version: "0.13.0", update: "0.13.0" }), "Then click the ssoxy icon again.");
assert.equal(old.title, "Update the extension");
assert.equal(old.state, "warn");
const said = shown(ready({ protocol: 2, version: "0.13.0", update: "0.13.0" }));
for (const part of [
  "Connected to ssoxy v0.13.0",
  "needs extension 0.13.0 or later",
  "This one is v0.12.1",
  "extensions page",
  "ssoxy setup --browser chrome --unpacked",
  "Then click the ssoxy icon again.",
]) assert.ok(said.includes(part), `${part}\n${said}`);
// ssoxy that doesn't say its version: still said, with no "vnull".
assert.ok(!shown(ready({ protocol: 2, version: null, update: "0.13.0" })).includes("null"));

// An answer that isn't ready never says update on this ground, and the protocol notices are as ever.
assert.equal(connection({ status: "connecting" }).title, "Connecting…");
assert.equal(connection({ status: "x", code: "protocol_mismatch", host: { protocol: 1, version: "0.10.0", update: "0.13.0" }, protocol: 2, needs: "0.11.0" }).title, "Update ssoxy");
assert.equal(connection({ status: "x", code: "protocol_mismatch", host: { protocol: 3, version: "0.20.0" }, protocol: 2, needs: "0.11.0" }).title, "Update the extension");

// The welcome page asks again every few seconds only while ssoxy isn't connected: an extension that is
// connected but old is not waited for, and no longer says "This page checks again by itself".
const welcome = async (reply, n) => {
  const timers = [];
  const real = globalThis.setTimeout;
  globalThis.setTimeout = (_, ms) => timers.push(ms);
  globalThis.chrome = {
    runtime: { getManifest: () => ({ version: "0.12.1" }), sendMessage: async () => reply },
    permissions: { getAll: async () => ({ origins: [] }), contains: async () => true },
    storage: { sync: { get: async () => ({}) } },
  };
  delete elements.status;
  await import(pathToFileURL(join(dir, "welcome.js")) + `?${n}`);
  await new Promise((done) => setImmediate(done));
  globalThis.setTimeout = real;
  return { timers, text: text(elements.status.kids[0]) };
};
const again = "This page checks again by itself.";
const stale = await welcome(ready({ protocol: 2, version: "0.13.0", update: "0.13.0" }), 1);
assert.deepEqual(stale.timers, [], "an old extension is not asked about again");
assert.ok(stale.text.includes("Update the extension") && !stale.text.includes(again), stale.text);
assert.deepEqual((await welcome(ready({ protocol: 2, version: "0.13.0", update: null }), 2)).timers, []);
const down = await welcome({ status: "Specified native messaging host not found.", name: "chrome" }, 3);
assert.deepEqual(down.timers, [3000], "a host that isn't there is asked about again");
assert.ok(down.text.includes(again), down.text);
console.log("ok");
