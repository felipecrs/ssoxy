// Task: read a public web page. The same URLs through ssoxy's web tools and through the two
// browser MCP servers an agent would use for it, each in its shortest flow.
import { runFlow, median, selectedPage } from '../lib/flow.mjs';
import { startSsoxyWeb, startPlaywright, startDevtools, scratch } from '../lib/paths.mjs';
import { estimateTokens } from '../lib/mcp.mjs';

/** `early` is on the page's first screen, `late` near its end (checked only for whole-page flows). */
export const PAGES = [
  { url: 'https://en.wikipedia.org/wiki/HTTP_cookie', early: 'small block of', late: 'external links' },
  { url: 'https://developer.mozilla.org/en-US/docs/Web/API/Fetch_API', early: 'fetch api', late: 'see also' },
  { url: 'https://doc.rust-lang.org/book/ch04-01-what-is-ownership.html', early: 'ownership', late: 'return values and scope' },
  { url: 'https://kubernetes.io/docs/concepts/overview/', early: 'kubernetes', late: "what's next" },
  { url: 'https://docs.python.org/3/library/json.html', early: 'json encoder and decoder', late: 'command-line interface' },
  { url: 'https://github.com/tokio-rs/tokio', early: 'tokio', late: 'license' },
];

const DROP = 'document.body.innerText';

/** [id, label, which server, steps for a URL, which phrases the answer must hold] */
const PATHS = [
  ['ssoxy-first', 'ssoxy `fetch`, first part (default 5,000 characters)', 'ssoxy', (u) => [{ tool: 'fetch', args: { url: u } }], ['early']],
  ['ssoxy-whole', 'ssoxy `fetch`, whole page in one call', 'ssoxy', (u) => [{ tool: 'fetch', args: { url: u, max_length: 2_000_000 } }], ['early', 'late']],
  ['pw-snapshot', 'Playwright MCP: `browser_navigate` + `browser_snapshot`', 'pw', (u) => [{ tool: 'browser_navigate', args: { url: u } }, { tool: 'browser_snapshot' }], ['early', 'late']],
  ['pw-text', 'Playwright MCP: `browser_navigate` + `browser_evaluate` of the page text', 'pw', (u) => [{ tool: 'browser_navigate', args: { url: u } }, { tool: 'browser_evaluate', args: { function: `() => ${DROP}` } }], ['early', 'late']],
  ['dt-snapshot', 'Chrome DevTools MCP: `new_page` + `take_snapshot`', 'dt', (u) => [{ tool: 'new_page', args: { url: u } }, { tool: 'take_snapshot', args: (r) => ({ pageId: selectedPage(r[0]) }) }], ['early', 'late']],
  ['dt-text', 'Chrome DevTools MCP: `new_page` + `evaluate_script` of the page text', 'dt', (u) => [{ tool: 'new_page', args: { url: u } }, { tool: 'evaluate_script', args: (r) => ({ pageId: selectedPage(r[0]), function: `() => ${DROP}` }) }], ['early', 'late']],
];

const SERVERS = { ssoxy: startSsoxyWeb, pw: startPlaywright, dt: startDevtools };

/**
 * Search a site: Wikipedia's own search, which any of the three can reach with no bot check. Each
 * run asks for something else, because ssoxy keeps the pages it read for ten minutes.
 */
const QUERIES = ['http cookie', 'http cookies explained', 'browser cookie', 'session cookie', 'web cookie'];
const wikiSearch = (q) => `https://en.wikipedia.org/w/index.php?search=${encodeURIComponent(q)}&fulltext=1&ns0=1`;
const SEARCH_PATHS = [
  ['ssoxy-search', 'ssoxy `search_site`', 'ssoxy', (q) => [{ tool: 'search_site', args: { site: 'en.wikipedia.org', query: q } }]],
  ['pw-search', 'Playwright MCP: `browser_navigate` to the results page + `browser_snapshot`', 'pw', (q) => [{ tool: 'browser_navigate', args: { url: wikiSearch(q) } }, { tool: 'browser_snapshot' }]],
  ['dt-search', 'Chrome DevTools MCP: `new_page` to the results page + `take_snapshot`', 'dt', (q) => [{ tool: 'new_page', args: { url: wikiSearch(q) } }, { tool: 'take_snapshot', args: (r) => ({ pageId: selectedPage(r[0]) }) }]],
];

export async function run({ runs, log }) {
  const dir = scratch('web');
  const out = { pages: PAGES.map((p) => p.url), paths: {}, search: { paths: {} }, cold: {}, versions: {} };
  for (const server of Object.keys(SERVERS)) {
    const t0 = performance.now();
    const client = await SERVERS[server](dir);
    out.versions[server] = client.serverInfo;
    const tools = await client.listTools();
    out[`tools_${server}`] = { count: tools.count, tokens: tools.tokens, bytes: tools.bytes };
    for (const [id, label, srv, steps, need] of PATHS.filter((p) => p[2] === server)) {
      const trials = [];
      for (let pass = 0; pass < runs; pass++) {
        for (const page of PAGES) {
          // ssoxy keeps pages it read for ten minutes, so each read gets its own address.
          const url = server === 'ssoxy' ? `${page.url}${page.url.includes('?') ? '&' : '?'}ssoxy-bench=${id}-${pass}` : page.url;
          const r = await runFlow(client, steps(url));
          if (server === 'dt') await client.callTool('close_page', { pageId: selectedPage(r.results[0]) });
          const text = r.text.toLowerCase();
          const found = need.every((k) => text.includes(page[k]));
          const t = { url: page.url, pass, ok: r.ok && found, tokens: r.tokens, bytes: r.bytes, ms: Math.round(r.ms), calls: r.calls };
          if (!t.ok) t.why = r.ok ? `missing ${need.filter((k) => !text.includes(page[k])).join(', ')}` : r.text.slice(0, 160);
          if (!(server in out.cold)) out.cold[server] = Math.round(performance.now() - t0);
          trials.push(t);
          log(`web ${id} ${page.url.slice(8, 40)} run ${pass + 1}: ${t.ok ? 'ok' : 'FAIL ' + (t.why ?? '')} ${t.tokens} tokens ${t.ms} ms`);
        }
      }
      out.paths[id] = { label, trials };
    }
    for (const [id, label, srv, steps] of SEARCH_PATHS.filter((p) => p[2] === server)) {
      const trials = [];
      for (let pass = 0; pass < runs; pass++) {
        const r = await runFlow(client, steps(QUERIES[pass % QUERIES.length]));
        if (server === 'dt') await client.callTool('close_page', { pageId: selectedPage(r.results[0]) });
        const ok = r.ok && r.text.toLowerCase().includes('cookie');
        trials.push({ ok, tokens: r.tokens, bytes: r.bytes, ms: Math.round(r.ms), calls: r.calls });
        log(`web ${id} run ${pass + 1}: ${ok ? 'ok' : 'FAIL'} ${r.tokens} tokens ${Math.round(r.ms)} ms`);
      }
      out.search.paths[id] = { label, trials };
    }
    if (server === 'pw') {
      const ua = await client.callTool('browser_evaluate', { function: '() => navigator.userAgent' });
      out.versions.chrome = /Chrome\/[\d.]+/.exec(ua.result?.content?.[0]?.text ?? '')?.[0];
    }
    client.close();
  }
  // Reference: the raw HTML a plain GET returns (not an agent tool, and it needs no browser).
  out.rawHtml = {};
  for (const p of PAGES) {
    try {
      const res = await fetch(p.url, { headers: { 'user-agent': 'ssoxy-benchmarks/1 (+https://github.com/felipecrs/ssoxy)' } });
      out.rawHtml[p.url] = estimateTokens(Buffer.byteLength(await res.text(), 'utf8'));
    } catch { out.rawHtml[p.url] = null; }
  }
  return out;
}
