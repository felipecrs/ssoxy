// Runs the extension's scopes.js on the hosts and patterns given as JSON on stdin and prints what it
// says, for tests/scopes.rs: `{"hosts": [...], "patterns": [...]}` in, `{"scopes": {host: [...]},
// "suffix": {host: n}, "wide": {pattern: bool}, "rules": [...]}` out. The same files the popup and
// the worker load. `rules` is every rule of suffixes.js, read here by a second reader of its format
// (see gen-suffixes.mjs) so the test can hold scopes.js's reading to the `psl` crate's.
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { join } from "node:path";

const dir = join(import.meta.dirname, "..", "extension");
await import(pathToFileURL(join(dir, "suffixes.js")));
await import(pathToFileURL(join(dir, "scopes.js")));
const { scopes, wide, suffixLabels } = globalThis.ssoxyScopes;
const input = JSON.parse(readFileSync(0, "utf8"));
// One entry of the trie at a time: `path` is the labels from the top level down to the node.
const rules = [];
const s = globalThis.ssoxySuffixes;
let i = 0;
const walk = (path) => {
  for (;;) {
    const from = i;
    while (i < s.length && !",()".includes(s[i])) i++;
    const label = s.slice(from, i);
    if (label === "") rules.push(path);
    else if (s[i] === "(") (i++, walk([...path, label]));
    else rules.push([...path, label]);
    if (s[i] !== ",") break;
    i++;
  }
  if (s[i] === ")") i++;
};
walk([]);
const map = (list, f) => Object.fromEntries(list.map((x) => [x, f(x)]));
console.log(
  JSON.stringify({
    scopes: map(input.hosts, scopes),
    suffix: map(input.hosts, (h) => suffixLabels(h.split("."))),
    wide: map(input.patterns, wide),
    rules: rules.map((p) => p.reverse().join(".")),
  }),
);
