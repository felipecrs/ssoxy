// A flow is the shortest list of tool calls that answers a task. It is a floor for the browser
// paths: a real agent also spends calls and tokens deciding what to click.
import { textOf } from './mcp.mjs';

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/**
 * Run `steps` on `client`. A step is `{ tool, args }` (args may be a function of the earlier
 * results), `{ sleep }` for the wait an agent needs while a page renders, or `{ tool, args,
 * keep: false }` for a call whose result is not part of the answer. Context cost sums the results.
 */
export async function runFlow(client, steps) {
  const t0 = performance.now();
  const results = [];
  let tokens = 0, bytes = 0, images = 0, calls = 0, ok = true;
  for (const step of steps) {
    if (step.sleep) { await sleep(step.sleep); continue; }
    const args = typeof step.args === 'function' ? step.args(results) : step.args ?? {};
    const r = await client.callTool(step.tool, args);
    calls++;
    tokens += r.tokens; bytes += r.textBytes; images += r.images;
    if (!r.ok) ok = false;
    results.push(r);
    if (!r.ok) break;
  }
  const text = results.map(textOf).join('\n');
  return { ok, ms: performance.now() - t0, tokens, bytes, images, calls, text, results };
}

export const median = (xs) => {
  const s = [...xs].sort((a, b) => a - b);
  return s.length ? (s.length % 2 ? s[(s.length - 1) / 2] : (s[s.length / 2 - 1] + s[s.length / 2]) / 2) : NaN;
};

/** The page id Chrome DevTools MCP gives the selected page, from `new_page`'s text. */
export const selectedPage = (r) => Number(/^(\d+):.*\[selected\]/m.exec(textOf(r))?.[1] ?? 1);
