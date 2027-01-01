// Runs `record()` and `recorded()` of the extension's background.js
// (docs/adr/0110-record-the-pages-own-script-request.md) against a page that is a few fakes: which
// script's answer they keep, and that the page still gets it. For tests/record.rs. Both run in
// the page, so they use nothing but the page's globals, and their text is cut out of the file.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import assert from "node:assert/strict";

const code = readFileSync(join(import.meta.dirname, "..", "extension", "background.js"), "utf8").replace(/\r\n/g, "\n");
const source = (name) => {
  const from = code.indexOf(`function ${name}(`);
  assert.ok(from >= 0, `background.js has no ${name}()`);
  return code.slice(code.lastIndexOf("\n", from) + 1, code.indexOf("\n}\n", from) + 2);
};

// A page at `href` with `scripts` already in it. `add(src)` appends one, as a JSONP library does.
function page(href, scripts = []) {
  let observer;
  const script = (src) => ({ tagName: "SCRIPT", src });
  const window = {};
  const document = { scripts: scripts.map(script) };
  const globals = {
    window,
    document,
    location: new URL(href),
    URL,
    setTimeout,
    MutationObserver: class {
      constructor(f) {
        observer = f;
      }
      observe() {}
    },
  };
  const make = (name) => new Function(...Object.keys(globals), `return (${source(name)})`)(...Object.values(globals));
  return {
    window,
    record: make("record"),
    recorded: make("recorded"),
    add: (src) => observer([{ addedNodes: [{ nodeName: "#text" }, script(src)] }]),
  };
}

const API = "https://api.shop.example/h5/pc.query/1.0/";
const PATH = "/pc.query/1.0/";

// Nothing to record in before there is a web page.
assert.equal(page("about:blank").record(PATH, "_k"), false);

// A script appended after it is armed: the answer is kept as JSON, and the page's callback still
// runs, with its own `this` and arguments. Arming again changes nothing.
let p = page("https://shop.example/item/1");
assert.equal(p.record(PATH, "_k"), true);
assert.equal(p.record(PATH, "_k"), true);
const got = [];
p.window.cb1 = function (a, b) {
  got.push([this, a, b]);
  return "r";
};
p.add(`${API}?callback=cb1&sign=x`);
const me = {};
assert.equal(p.window.cb1.call(me, { list: [1] }, 2), "r");
assert.ok(got.length === 1 && got[0][0] === me);
assert.deepEqual(got[0].slice(1), [{ list: [1] }, 2]);
assert.deepEqual(await p.recorded("_k", 50), { text: '{"list":[1]}' });

// One already in the page when it arms. Another path, and one with no callback of the page's, are
// left alone.
const other = "https://api.shop.example/h5/other/1.0/?callback=cb3";
p = page("https://shop.example/item/1", [`${API}?callback=cb2`, other, `${API}?callback=nothing`, "not a url"]);
p.window.cb2 = () => {};
const untouched = () => {};
p.window.cb3 = untouched;
p.record(PATH, "_k");
assert.equal(p.window.cb3, untouched);
p.window.cb2({ a: 1 });
assert.deepEqual(await p.recorded("_k", 50), { text: '{"a":1}' });

// A refusal, and the page asking again: what is handed over is the second answer, waited for.
p = page("https://shop.example/item/1");
p.record(PATH, "_k");
p.window.first = () => {
  p.window.second = () => {};
  p.add(`${API}?callback=second`);
  setTimeout(() => p.window.second({ n: 2 }), 100);
};
p.add(`${API}?callback=first`);
p.window.first({ ret: "token" });
assert.deepEqual(await p.recorded("_k", 2000), { text: '{"n":2}' });

// The refusal was answered before the read looks, and the page asks again a moment later.
p = page("https://shop.example/item/1");
p.record(PATH, "_k");
p.window.refused = () => {};
p.add(`${API}?callback=refused`);
p.window.refused({ ret: "token" });
setTimeout(() => {
  p.window.again = () => {};
  p.add(`${API}?callback=again`);
  setTimeout(() => p.window.again({ n: 2 }), 100);
}, 20);
assert.deepEqual(await p.recorded("_k", 2000), { text: '{"n":2}' });

// A request that never answers: the last answer there is, once the wait is over.
p.window.third = () => {};
p.add(`${API}?callback=third`);
assert.deepEqual(await p.recorded("_k", 20), { text: '{"n":2}' });

// No request, no answer, or one over the limit: a reason, not a wait without end.
p = page("https://shop.example/item/1");
p.record(PATH, "_k");
assert.match((await p.recorded("_k", 20)).error, /no answer/);
assert.match((await p.recorded("_never", 20)).error, /no answer/);
p.window.big = () => {};
p.add(`${API}?callback=big`);
p.window.big("x".repeat(4 << 20));
assert.match((await p.recorded("_k", 20)).error, /no answer/);
