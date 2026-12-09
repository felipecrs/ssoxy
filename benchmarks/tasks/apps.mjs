// Task: read data from an app. Real MCP servers for Grafana and Argo CD, run behind ssoxy,
// against the public demos of both, and the same data read by driving a browser.
import { runFlow, median, selectedPage, openIn, closeOpened } from '../lib/flow.mjs';
import { startGrafana, startArgocd, startPlaywright, startDevtools, scratch } from '../lib/paths.mjs';
import { textOf } from '../lib/mcp.mjs';

const GRAFANA = 'https://play.grafana.org';
const DASHBOARD = 'lAoEVhD7z'; // "(Home) Kubernetes Integration"
const ARGOCD = 'https://cd.apps.argoproj.io';
// The wait an agent needs while a single-page app renders. 4 seconds left one Grafana snapshot
// with 1 of 7 titles in an earlier run (results/2026-12-09-run-1.json), so every browser flow waits 8.
const SETTLE = 8000;

const getJson = async (url) => (await fetch(url, { headers: { accept: 'application/json' } })).json();

/** Panel titles of a dashboard, rows included: the answer the agent needs. */
function panelTitles(dashboard) {
  const titles = new Set();
  const walk = (panels) => (panels ?? []).forEach((p) => { if (p.title) titles.add(p.title); walk(p.panels); });
  walk(dashboard.dashboard.panels);
  return [...titles];
}

const coverage = (needles, text) => (needles.length ? needles.filter((n) => text.includes(n)).length / needles.length : 1);

async function measure(id, label, client, steps, truth, runs, log, extra = {}) {
  const trials = [];
  for (let i = 0; i < runs; i++) {
    const r = await runFlow(client, steps());
    const cov = truth ? coverage(truth, r.text) : null;
    // `whole` is a complete answer; `ok` only that the calls worked.
    trials.push({ ok: r.ok, whole: r.ok && (cov === null || cov === 1), coverage: cov, tokens: r.tokens, bytes: r.bytes, images: r.images, ms: Math.round(r.ms), calls: r.calls });
    log(`apps ${id} run ${i + 1}: ${r.ok ? 'ok' : 'FAIL'} coverage ${cov === null ? 'n/a' : Math.round(cov * 100) + '%'} ${r.tokens} tokens ${Math.round(r.ms)} ms`);
    if (extra.after) await extra.after(r);
  }
  return { label, trials };
}

export async function run({ runs, log }) {
  const dir = scratch('apps');
  const out = { grafana: { paths: {} }, argocd: { paths: {} }, versions: {} };

  const dashboard = await getJson(`${GRAFANA}/api/dashboards/uid/${DASHBOARD}`);
  const titles = panelTitles(dashboard);
  const apps = (await getJson(`${ARGOCD}/api/v1/applications`)).items.map((a) => a.metadata.name);
  out.grafana.truth = { dashboard: dashboard.dashboard.title, panelTitles: titles.length };
  out.argocd.truth = { applications: apps.length };
  log(`apps ground truth: ${titles.length} panel titles, ${apps.length} Argo CD applications`);

  // Tool lists: what the agent's context holds before the first call.
  out.tools = {};
  for (const [id, start] of [
    ['mcp-grafana (all 80 tools, the default)', () => startGrafana(dir)],
    ['mcp-grafana (-enabled-tools search,dashboard)', () => startGrafana(dir, ['-enabled-tools', 'search,dashboard'])],
    ['argocd-mcp (read-only)', () => startArgocd(dir)],
  ]) {
    const c = await start();
    const t = await c.listTools();
    out.tools[id] = { count: t.count, tokens: t.tokens, bytes: t.bytes, coldMs: Math.round(c.startMs), server: c.serverInfo };
    c.close();
  }

  // Grafana
  {
    const c = await startGrafana(dir);
    out.versions.grafana = c.serverInfo;
    out.grafana.paths['mcp-grafana-summary'] = await measure('mcp-grafana get_dashboard_summary', 'mcp-grafana behind ssoxy: `get_dashboard_summary` (the uid is known)', c,
      () => [{ tool: 'get_dashboard_summary', args: { uid: DASHBOARD } }], titles, runs, log);
    out.grafana.paths['mcp-grafana-search'] = await measure('mcp-grafana search+summary', 'mcp-grafana behind ssoxy: `search_dashboards` + `get_dashboard_summary`', c,
      () => [{ tool: 'search_dashboards', args: { query: 'Kubernetes Integration' } }, { tool: 'get_dashboard_summary', args: { uid: DASHBOARD } }], titles, runs, log);
    c.close();
    const url = `${GRAFANA}/d/${DASHBOARD}`;
    const pw = await startPlaywright(dir);
    out.versions.playwright = pw.serverInfo;
    out.grafana.paths['pw-snapshot'] = await measure('grafana pw snapshot', 'Playwright MCP: open the page (`browser_tabs`) + wait + `browser_snapshot` (the URL is known)', pw,
      () => [openIn('pw', url), { sleep: SETTLE }, { tool: 'browser_snapshot' }], titles, runs, log, { after: () => pw.callTool('browser_tabs', { action: 'close' }) });
    out.grafana.paths['pw-screenshot'] = await measure('grafana pw screenshot', 'Playwright MCP: open the page + wait + `browser_take_screenshot`', pw,
      () => [openIn('pw', url), { sleep: SETTLE }, { tool: 'browser_take_screenshot' }], null, runs, log, { after: () => pw.callTool('browser_tabs', { action: 'close' }) });
    out.argocd.paths['pw-snapshot'] = await measure('argocd pw snapshot', 'Playwright MCP: open the page + wait + `browser_snapshot`', pw,
      () => [openIn('pw', `${ARGOCD}/applications`), { sleep: SETTLE }, { tool: 'browser_snapshot' }], apps, runs, log, { after: () => pw.callTool('browser_tabs', { action: 'close' }) });
    pw.close();
    const dt = await startDevtools(dir);
    out.versions.devtools = dt.serverInfo;
    const dtSteps = (u) => () => [openIn('dt', u), { sleep: SETTLE }, { tool: 'take_snapshot', args: (r) => ({ pageId: selectedPage(r[0]) }) }];
    const closeLast = (r) => closeOpened(dt, 'dt', r);
    out.grafana.paths['dt-snapshot'] = await measure('grafana dt snapshot', 'Chrome DevTools MCP: `new_page` + wait + `take_snapshot`', dt, dtSteps(url), titles, runs, log, { after: closeLast });
    out.argocd.paths['dt-snapshot'] = await measure('argocd dt snapshot', 'Chrome DevTools MCP: `new_page` + wait + `take_snapshot`', dt, dtSteps(`${ARGOCD}/applications`), apps, runs, log, { after: closeLast });
    dt.close();
  }
  // Argo CD
  {
    const c = await startArgocd(dir);
    out.versions.argocd = c.serverInfo;
    out.argocd.paths['argocd-mcp'] = await measure('argocd-mcp list_applications', 'argocd-mcp behind ssoxy: `list_applications`', c,
      () => [{ tool: 'list_applications' }], apps, runs, log);
    c.close();
  }
  return out;
}
