// Runs the extension's sites.js `connection()` and `statusLine()` (what the popup and the welcome page
// say about ssoxy: connected, which versions, and when to update, ADR 0079) against a fake of the DOM
// that only keeps text, for tests/connection.rs. Exits non-zero, saying what failed.
import assert from "node:assert/strict";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const dir = join(import.meta.dirname, "..", "extension");
globalThis.document = { createElement: (tag) => ({ tag, kids: [], append(...k) { this.kids.push(...k); } }) };
globalThis.chrome = { runtime: { getManifest: () => ({ version: "0.12.1" }) } };
for (const f of ["suffixes.js", "scopes.js", "wanted.js"]) await import(pathToFileURL(join(dir, f)));
const { connection, statusLine } = await import(pathToFileURL(join(dir, "sites.js")));

const text = (el) => (typeof el === "string" ? el : el.kids.map(text).join(" "));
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
console.log("ok");
