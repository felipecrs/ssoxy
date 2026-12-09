// A flow is the shortest list of tool calls that answers a task. It is a floor for the browser
// paths: a real agent also spends calls and tokens deciding what to click.
import { textOf } from './mcp.mjs';

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/**
 * Run `steps` on `client`. A step is `{ tool, args }` (args may be a function of the earlier
 * results), `{ sleep }` for the wait an agent needs while a page renders, or `{ tool, args,
 * keep: false }` for a call whose result is not part of the answer. Context cost sums the results,
 * and the time leaves the sleeps out.
 */
export async function runFlow(client, steps) {
  const t0 = performance.now();
  const results = [];
  let tokens = 0, bytes = 0, images = 0, calls = 0, ok = true, slept = 0;
  for (const step of steps) {
    if (step.sleep) { await sleep(step.sleep); slept += step.sleep; continue; }
    const args = typeof step.args === 'function' ? step.args(results) : step.args ?? {};
    const r = await client.callTool(step.tool, args);
    calls++;
    tokens += r.tokens; bytes += r.textBytes; images += r.images;
    if (!r.ok) ok = false;
    results.push(r);
    if (!r.ok) break;
  }
  const text = results.map(textOf).join('\n');
  // `ms` leaves the waits out: how long a page needs to render is a choice the agent makes.
  return { ok, ms: performance.now() - t0 - slept, waitedMs: slept, tokens, bytes, images, calls, text, results };
}

export const median = (xs) => {
  const s = [...xs].sort((a, b) => a - b);
  return s.length ? (s.length % 2 ? s[(s.length - 1) / 2] : (s[s.length / 2 - 1] + s[s.length / 2]) / 2) : NaN;
};

/** The page id Chrome DevTools MCP gives the selected page, from `new_page`'s text. */
export const selectedPage = (r) => Number(/^(\d+):.*\[selected\]/m.exec(textOf(r))?.[1] ?? 1);

let contexts = 0;

/**
 * The step that opens `url` in a browser context of its own, as ssoxy does for every page, so no
 * read finds the cache another one warmed. `server` is `pw` (Playwright MCP) or `dt` (DevTools MCP).
 */
export function openIn(server, url) {
  const isolatedContext = `bench-${++contexts}`;
  return server === 'pw'
    ? { tool: 'browser_tabs', args: { action: 'new', url, isolatedContext } }
    : { tool: 'new_page', args: { url, isolatedContext } };
}

/** Close the page `openIn` opened, after the flow: closing is not part of the answer. */
export const closeOpened = (client, server, flow) =>
  server === 'pw'
    ? client.callTool('browser_tabs', { action: 'close' })
    : client.callTool('close_page', { pageId: selectedPage(flow.results[0]) });
