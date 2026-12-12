// Parses every ```mermaid block in the repository's Markdown with the Mermaid the site ships, so a
// syntax error fails the build instead of showing as a red parse error on the page. A `;` in a
// sequence diagram message once did. Runs before `astro build`.
import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { join } from "node:path";
import { JSDOM } from "jsdom";

// Mermaid's parser needs a DOM for its sanitizer.
const { window } = new JSDOM("<!doctype html><html><body></body></html>");
globalThis.window = window;
globalThis.document = window.document;
const { default: mermaid } = await import("mermaid");
mermaid.initialize({ startOnLoad: false });

const root = fileURLToPath(new URL("../../", import.meta.url));
const skip = new Set(["node_modules", "dist", "target", ".git", ".claude", ".astro"]);

function* markdown(dir) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (skip.has(entry.name)) continue;
    const path = join(dir, entry.name);
    if (entry.isDirectory()) yield* markdown(path);
    else if (/\.mdx?$/.test(entry.name)) yield path;
  }
}

let blocks = 0;
let failed = 0;
for (const file of markdown(root)) {
  const text = readFileSync(file, "utf8").replace(/\r\n/g, "\n");
  for (const match of text.matchAll(/^```mermaid[ \t]*\n([\s\S]*?)^```/gm)) {
    blocks++;
    const line = text.slice(0, match.index).split("\n").length;
    try {
      await mermaid.parse(match[1]);
    } catch (error) {
      failed++;
      console.error(`${file.slice(root.length)}:${line}: ${String(error.message).split("\n").slice(0, 3).join(" | ")}`);
    }
  }
}
if (!blocks) {
  console.error("No Mermaid diagrams found: the fence pattern or the folders no longer match.");
  process.exit(1);
}
if (failed) {
  console.error(`${failed} of ${blocks} Mermaid diagrams do not parse.`);
  process.exit(1);
}
console.log(`${blocks} Mermaid diagrams parse.`);
