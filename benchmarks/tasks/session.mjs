// Task: keep reading an app after its session ends. A fake app (lab/app.mjs) ends every session
// after five good calls, and the agent keeps calling fifteen more times. Nobody signs in again, so
// this shows what each path hands the agent once the session is gone, not how it recovers: the
// SSO lab in the repo covers recovery (docs/e2e-tests.md).
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { startLab } from '../lab/app.mjs';
import { runFlow, median } from '../lib/flow.mjs';
import { McpClient } from '../lib/mcp.mjs';
import { BENCH_DIR, scratch, ssoxyEnv } from '../lib/paths.mjs';

const SERVER = fileURLToPath(new URL('../lab/mcp-server.mjs', import.meta.url));
const GOOD = 5;
const GONE = 15;
const EXPLAINS = /expired|log in|sign in|unauthori[sz]ed|\b401\b/i;

const PATHS = {
  'ssoxy + MCP server': {
    start: (lab, dir) => McpClient.start('ssoxy', ['run', lab.origin, '--method', 'cookies', '--browser', 'chrome', '--seed-cookie', 'lab_session=valid', '--no-open', '--mcp',
      '--env', 'LAB_URL={url}', '--env', 'LAB_TOKEN={token}', '--', process.execPath, SERVER], { cwd: BENCH_DIR, env: ssoxyEnv(dir) }),
    steps: () => [{ tool: 'list_items' }],
  },
  'copied cookie + MCP server': {
    start: (lab) => McpClient.start(process.execPath, [SERVER], { cwd: BENCH_DIR, env: { LAB_URL: lab.origin, LAB_COOKIE: 'lab_session=valid' } }),
    steps: () => [{ tool: 'list_items' }],
  },
  'Playwright MCP, signed-in profile': {
    start: (lab, dir) => {
      const state = join(dir, 'state.json');
      writeFileSync(state, JSON.stringify({ cookies: [{ name: 'lab_session', value: 'valid', domain: '127.0.0.1', path: '/', expires: -1, httpOnly: true, secure: false, sameSite: 'Lax' }], origins: [] }));
      return McpClient.start('mise', ['x', 'npm:@playwright/mcp', '--', 'playwright-mcp', '--headless', '--isolated', '--browser', 'chrome', '--storage-state', state, '--output-dir', join(dir, 'pw')], { cwd: BENCH_DIR });
    },
    steps: (lab) => [{ tool: 'browser_navigate', args: { url: `${lab.origin}/items` } }, { tool: 'browser_snapshot' }],
  },
};

export async function run({ runs, log }) {
  const dir = scratch('session');
  const out = { calls: { good: GOOD, expired: GONE }, paths: {} };
  for (const [name, path] of Object.entries(PATHS)) {
    const calls = [];
    for (let run = 0; run < runs; run++) {
      const lab = await startLab(); // a fresh app, signed in, for every run
      const client = await path.start(lab, dir);
      for (let i = 0; i < GOOD + GONE; i++) {
        if (i === GOOD) lab.expire();
        const r = await runFlow(client, path.steps(lab));
        const gotData = r.ok && r.text.includes('service-01');
        const c = { phase: i < GOOD ? 'good' : 'expired', ok: gotData, tokens: r.tokens, ms: Math.round(r.ms) };
        // Paths on the machine that ran it stay out of the published file.
        if (!gotData && run === 0 && i === GOOD) c.example = r.text.replace(/[A-Za-z]:\\[^\s)\]]*|\/tmp\/[^\s)\]]*/g, '<path>').replace(/\s+/g, ' ').slice(0, 240);
        calls.push(c);
      }
      client.close();
      lab.close();
      log(`session ${name} run ${run + 1} done`);
    }
    const of = (phase) => calls.filter((c) => c.phase === phase);
    const rate = (xs) => xs.filter((c) => c.ok).length / xs.length;
    out.paths[name] = {
      goodRate: rate(of('good')),
      expiredRate: rate(of('expired')),
      expiredTokensMedian: median(of('expired').map((c) => c.tokens)),
      expiredMsMedian: median(of('expired').map((c) => c.ms)),
      example: calls.find((c) => c.example)?.example,
    };
  }
  return out;
}
