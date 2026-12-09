#!/usr/bin/env node
// Usage: node report.mjs [results/DATE.json]
// Turns a results file into the Markdown tables the comparison page shows.
import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { median } from './lib/flow.mjs';

const dir = fileURLToPath(new URL('./results/', import.meta.url));
const file = process.argv[2] ?? join(dir, readdirSync(dir).filter((f) => f.endsWith('.json')).sort().at(-1));
const r = JSON.parse(readFileSync(file, 'utf8'));

const n = (x) => (Number.isFinite(x) ? Math.round(x).toLocaleString('en-US') : 'n/a');
const s = (ms) => (Number.isFinite(ms) ? (ms / 1000).toFixed(1) : 'n/a');
const pct = (x) => (x === null || x === undefined ? 'n/a' : `${Math.round(x * 100)}%`);
const row = (...cells) => `| ${cells.join(' | ')} |`;
const table = (head, rows) => [row(...head), row(...head.map(() => '---')), ...rows].join('\n');
const code = (label) => label; // labels already carry their backticks

/** Median over runs for each key, then the median of those across keys. */
function perKey(trials, key, field) {
  const by = new Map();
  for (const t of trials) by.set(t[key], [...(by.get(t[key]) ?? []), t[field]]);
  return new Map([...by].map(([k, v]) => [k, median(v)]));
}
const medianOf = (map) => median([...map.values()]);
const okRate = (trials) => `${trials.filter((t) => t.ok).length} of ${trials.length}`;

const out = [];
const h = (t) => out.push(`\n### ${t}\n`);

// Reading a page
h('Read a public web page');
{
  const paths = r.web.paths;
  const rows = Object.entries(paths).map(([id, p]) => {
    const tokens = perKey(p.trials, 'url', 'tokens');
    const ms = perKey(p.trials, 'url', 'ms');
    const all = [...tokens.values()];
    return row(code(p.label), p.trials[0].calls, n(medianOf(tokens)), `${n(Math.min(...all))} to ${n(Math.max(...all))}`, s(medianOf(ms)), okRate(p.trials));
  });
  out.push(table(['Path', 'Calls', 'Tokens per page (median)', 'Range over the pages', 'Seconds (median)', 'Reads that worked'], rows));
  const base = (id) => perKey(r.web.paths[id].trials, 'url', 'tokens');
  const ratio = (a, b) => median([...base(a)].map(([u, t]) => t / base(b).get(u)));
  out.push('\nMedian, over the pages, of each path\'s tokens divided by ssoxy\'s:\n');
  out.push(table(['Path', 'vs `fetch`, first part', 'vs `fetch`, whole page'], ['pw-snapshot', 'pw-text', 'dt-snapshot', 'dt-text'].map((id) =>
    row(r.web.paths[id].label, `${ratio(id, 'ssoxy-first').toFixed(1)}x`, `${ratio(id, 'ssoxy-whole').toFixed(1)}x`))));
  out.push('\nTokens per page, by page (median of the runs):\n');
  const ids = Object.keys(paths);
  out.push(table(['Page', ...ids.map((i) => `\`${i}\``), 'raw HTML'], r.web.pages.map((u) =>
    row(u.replace(/^https:\/\//, ''), ...ids.map((i) => n(perKey(paths[i].trials, 'url', 'tokens').get(u))), n(r.web.rawHtml[u])))));
  const bad = Object.entries(paths).flatMap(([id, p]) => p.trials.filter((t) => !t.ok).map((t) => `${id}: ${t.url} (${t.why})`));
  if (bad.length) out.push(`\nReads that failed:\n\n${bad.map((b) => `- ${b}`).join('\n')}`);
}

h('Search one site (Wikipedia)');
{
  const rows = Object.values(r.web.search.paths).map((p) => row(p.label, p.trials[0].calls, n(median(p.trials.map((t) => t.tokens))), s(median(p.trials.map((t) => t.ms))), okRate(p.trials)));
  out.push(table(['Path', 'Calls', 'Tokens (median)', 'Seconds (median)', 'Runs that worked'], rows));
}

// Apps
for (const [key, title] of [['grafana', `Read a Grafana dashboard (${r.apps.grafana.truth.dashboard}, ${r.apps.grafana.truth.panelTitles} panel titles)`], ['argocd', `List Argo CD applications (${r.apps.argocd.truth.applications} applications)`]]) {
  h(title);
  const rows = Object.values(r.apps[key].paths).map((p) => {
    const checked = p.trials[0].coverage !== null;
    const cov = p.trials.map((t) => t.coverage);
    return row(p.label, p.trials[0].calls, n(median(p.trials.map((t) => t.tokens))) + (p.trials[0].images ? ` (${p.trials[0].images} image)` : ''),
      checked ? `${pct(median(cov))}, lowest ${pct(Math.min(...cov))}` : 'not checked',
      checked ? `${p.trials.filter((t) => t.whole).length} of ${p.trials.length}` : 'not checked',
      s(median(p.trials.map((t) => t.ms))));
  });
  out.push(table(['Path', 'Calls', 'Tokens (median)', 'Answer found (median, lowest run)', 'Runs with the whole answer', 'Seconds (median, waits left out)'], rows));
}

h('Tool definitions in the context before the first call');
{
  const rows = [
    ['`ssoxy web mcp`', r.web.tools_ssoxy], ['Playwright MCP', r.web.tools_pw], ['Chrome DevTools MCP', r.web.tools_dt],
    ...Object.entries(r.apps.tools).map(([k, v]) => [k, v]),
  ].map(([k, v]) => row(k, v.count, n(v.tokens)));
  out.push(table(['Server', 'Tools', 'Tokens'], rows));
}

h('Start-up');
{
  const rows = [['`ssoxy web mcp`, first page read', r.web.cold.ssoxy], ['Playwright MCP, first page read', r.web.cold.pw], ['Chrome DevTools MCP, first page read', r.web.cold.dt],
    ...Object.entries(r.apps.tools).map(([k, v]) => [`${k}, until it answers \`initialize\``, v.coldMs])].map(([k, ms]) => row(k, s(ms)));
  out.push(table(['From spawning the server to', 'Seconds'], rows));
}

h('When the session has ended');
{
  const rows = Object.entries(r.session.paths).map(([name, p]) => row(name, pct(p.goodRate), pct(p.expiredRate), n(p.expiredTokensMedian), s(p.expiredMsMedian)));
  out.push(table(['Path', `Good calls that worked (${r.session.calls.good} per run)`, `After the session ended (${r.session.calls.expired} per run)`, 'Tokens per failed call (median)', 'Seconds per failed call (median)'], rows));
}

const text = out.join('\n') + '\n';
const pin = (name) => r.pins?.[name] ?? 'unpinned';
const versions = [`ssoxy ${pin('packslip:github.com/felipecrs/ssoxy')}`, `Playwright MCP ${pin('npm:@playwright/mcp')} (Playwright ${r.web.versions.pw?.version})`,
  `Chrome DevTools MCP ${pin('npm:chrome-devtools-mcp')}`, `mcp-grafana ${pin('github:grafana/mcp-grafana')}`, `argocd-mcp ${pin('npm:argocd-mcp')}`, r.web.versions.chrome].join('; ');
writeFileSync(file.replace(/\.json$/, '.md'), `# Benchmark results, ${r.date}\n\n${r.platform}; ${r.cpu}; ${r.memoryGiB} GiB; Node ${r.node}; ${r.runs} runs.\n\nVersions (pinned in mise.toml): ${versions}.\n${text}`);
console.log(text);
