// The SSO lab's runner: logs in to the lab's sites in a real Chromium over CDP, the way a user would,
// then runs the official MCP servers through ssoxy-cookies and checks what comes back. Arguments
// name the scenarios to run (default: all but the slow ones); see SCENARIOS below and
// docs/e2e-tests.md#the-sso-lab.
import { execFile, spawn } from 'node:child_process';
import { mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { setTimeout as sleep } from 'node:timers/promises';
import { Client } from '@modelcontextprotocol/client';
import { StdioClientTransport } from '@modelcontextprotocol/client/stdio';

const PROFILE = `${process.env.HOME}/.config/chromium`;
const USER = { login: 'lab@lab.test', password: 'password' };
const SITES = {
  // Grafana behind the IAP stand-in: the session is the proxy's cookie.
  iap: {
    url: 'https://grafana-iap.lab.test',
    session: '__Host-GCP_IAP_AUTH_TOKEN_LAB',
    logout: '/oauth2/sign_out',
  },
  // Grafana's own SSO login, under a sub path: the session is grafana_session.
  sso: { url: 'https://grafana.lab.test/grafana', session: 'grafana_session', logout: '/logout' },
};
const ROTATION_SECS = 120; // GF_AUTH_TOKEN_ROTATION_INTERVAL_MINUTES in compose.yaml

const started = Date.now();
const stamp = () => {
  const s = Math.floor((Date.now() - started) / 1000);
  return `${String(Math.floor(s / 60)).padStart(2, '0')}:${String(s % 60).padStart(2, '0')}`;
};
const log = (...args) => console.log(`[${stamp()}]`, ...args);
const results = [];

class Failed extends Error {}
function check(ok, what) {
  if (!ok) throw new Failed(what);
}

// --- Chromium over CDP ---------------------------------------------------------------------------

class Browser {
  static async start() {
    const proc = spawn(
      'chromium',
      [
        '--headless',
        '--no-sandbox',
        '--password-store=basic',
        `--user-data-dir=${PROFILE}`,
        '--remote-debugging-port=9222',
        '--no-first-run',
        '--no-default-browser-check',
        'about:blank',
      ],
      { stdio: ['ignore', 'ignore', 'pipe'] },
    );
    let stderr = '';
    proc.stderr.on('data', (d) => (stderr += d));
    const exited = new Promise((resolve) => proc.on('exit', resolve));
    for (let i = 0; i < 100; i++) {
      try {
        const version = await (await fetch('http://127.0.0.1:9222/json/version')).json();
        const browser = new Browser(proc, exited, version.webSocketDebuggerUrl);
        await browser.opened;
        return browser;
      } catch {
        if (proc.exitCode !== null) break;
        await sleep(100);
      }
    }
    throw new Error(`Chromium did not start:\n${stderr}`);
  }

  constructor(proc, exited, url) {
    this.proc = proc;
    this.exited = exited;
    this.next = 1;
    this.pending = new Map();
    this.ws = new WebSocket(url);
    this.opened = new Promise((resolve, reject) => {
      this.ws.onopen = resolve;
      this.ws.onerror = reject;
    });
    this.ws.onmessage = (event) => {
      const msg = JSON.parse(event.data);
      if (msg.id) this.settle(msg.id, msg.error?.message, msg.result);
    };
    // A dropped connection fails the calls still waiting, rather than leaving them to hang the run.
    this.ws.onclose = () => {
      for (const id of [...this.pending.keys()]) this.settle(id, 'the connection to Chromium closed');
    };
  }

  /** One CDP call. Chromium must answer within a minute, or the call fails. */
  send(method, params = {}, sessionId) {
    const id = this.next++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => this.settle(id, 'no answer within 60s'), 60_000);
      this.pending.set(id, { resolve, reject, method, timer });
      if (this.ws.readyState === WebSocket.OPEN) this.ws.send(JSON.stringify({ id, method, params, sessionId }));
      else this.settle(id, 'the connection to Chromium is closed');
    });
  }

  settle(id, error, result) {
    const call = this.pending.get(id);
    if (!call) return;
    this.pending.delete(id);
    clearTimeout(call.timer);
    if (error) call.reject(new Error(`${call.method}: ${error}`));
    else call.resolve(result);
  }

  async page() {
    const { targetId } = await this.send('Target.createTarget', { url: 'about:blank' });
    const { sessionId } = await this.send('Target.attachToTarget', { targetId, flatten: true });
    return new Page(this, sessionId);
  }

  /** Every cookie the browser holds for `url`, with its attributes (values stay here). */
  async cookies(url) {
    const { cookies } = await this.send('Storage.getCookies');
    const host = new URL(url).hostname;
    return cookies.filter((c) => host === c.domain.replace(/^\./, '') || host.endsWith(c.domain));
  }

  /** Quits the way a user does, so Chromium writes its cookie store and exits cleanly; kills it if it hangs. */
  async close() {
    await this.send('Browser.close').catch(() => {});
    if (!(await Promise.race([this.exited.then(() => true), sleep(30_000, false)]))) {
      this.proc.kill('SIGKILL');
      await this.exited;
    }
  }
}

class Page {
  constructor(browser, sessionId) {
    this.browser = browser;
    this.sessionId = sessionId;
  }

  async eval(expression) {
    const { result, exceptionDetails } = await this.browser.send(
      'Runtime.evaluate',
      { expression, returnByValue: true, awaitPromise: true },
      this.sessionId,
    );
    if (exceptionDetails) throw new Error(exceptionDetails.text);
    return result.value;
  }

  async goto(url) {
    await this.browser.send('Page.navigate', { url }, this.sessionId);
    await sleep(300);
  }

  href() {
    return this.eval('location.href').catch(() => '');
  }

  /** The site's own view of the session: its /api/user as the page's JavaScript would ask. */
  status(site) {
    return this.eval(
      `fetch(${JSON.stringify(`${site.url}/api/user`)}, {headers: {'X-Requested-With': 'XMLHttpRequest'}}).then(r => r.status)`,
    ).catch(() => 0);
  }
}

/** Goes to the site and, if it sends us to Dex, fills in Dex's login form. Returns whether Dex asked. */
async function login(page, site) {
  await page.goto(`${site.url}/`);
  let asked = false;
  for (const deadline = Date.now() + 60_000; Date.now() < deadline; await sleep(250)) {
    const href = await page.href();
    if (href.startsWith('https://dex.lab.test/dex/auth')) {
      const submitted = await page
        .eval(
          `(() => {
            const login = document.querySelector('#login');
            if (!login || login.dataset.lab) return false;
            login.dataset.lab = 'submitted';
            login.value = ${JSON.stringify(USER.login)};
            document.querySelector('#password').value = ${JSON.stringify(USER.password)};
            login.form.submit();
            return true;
          })()`,
        )
        .catch(() => false);
      asked ||= submitted;
    } else if (href.startsWith(site.url) && (await page.status(site)) === 200) {
      return asked;
    }
  }
  throw new Failed(`could not log in to ${site.url}; the page is at ${await page.href()}`);
}

// --- ssoxy and the MCP servers -------------------------------------------------------------------

function run(cmd, args) {
  return new Promise((resolve) =>
    execFile(cmd, args, { timeout: 30_000 }, (error, stdout, stderr) =>
      resolve({ code: error ? (error.code ?? 1) : 0, stdout, stderr }),
    ),
  );
}

/** The cookie names `ssoxy-cookies cookies` reads from the browser's store, or null with its error. */
async function onDisk(site) {
  const r = await run('ssoxy-cookies', ['cookies', site.url, '--browser', 'chromium']);
  return r.code === 0 ? { names: r.stdout.split('\n').filter(Boolean) } : { error: r.stderr.trim() };
}

/** Waits until the site's session cookie is in Chromium's store on disk. Returns the seconds it took. */
async function waitOnDisk(site, timeout = 90_000) {
  const start = Date.now();
  let last;
  while (Date.now() - start < timeout) {
    last = await onDisk(site);
    if (last.names?.includes(site.session)) return (Date.now() - start) / 1000;
    await sleep(1000);
  }
  throw new Failed(`${site.session} never reached the cookie store: ${last.error ?? last.names}`);
}

/** Starts `ssoxy-cookies run <site> -- mcp-grafana` as an MCP host would, over stdio. */
async function grafanaMcp(site) {
  const transport = new StdioClientTransport({
    command: 'ssoxy-cookies',
    args: [
      'run',
      site.url,
      '--browser',
      'chromium',
      '--token-env',
      'GRAFANA_SERVICE_ACCOUNT_TOKEN',
      '--env',
      `GRAFANA_URL=${site.url}`,
      '--',
      'mcp-grafana',
    ],
    env: { ...process.env },
    stderr: 'pipe',
  });
  let stderr = '';
  transport.stderr.on('data', (d) => {
    stderr += d;
    for (const line of String(d).split('\n'))
      if (line.startsWith('ssoxy')) log(`  | ${line}`);
  });
  const client = new Client({ name: 'ssoxy-sso-lab', version: '1.0.0' });
  await client.connect(transport);
  return {
    client,
    pid: transport.pid,
    stderr: () => stderr,
    async call(name, args = {}) {
      const r = await client.callTool({ name, arguments: args });
      const text = (r.content ?? []).map((c) => c.text ?? '').join('\n');
      return { ok: !r.isError, text };
    },
    close: () => client.close(),
  };
}

/** How many times ssoxy rotated Grafana's session token, from its stderr. */
const rotations = (mcp) => mcp.stderr().match(/rotated Grafana's session token/g)?.length ?? 0;

const alive = (pid) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
};

/** Read tools, and a cheap write, through ssoxy: each must return the lab's real data. */
async function useGrafanaTools(mcp) {
  const { tools } = await mcp.client.listTools();
  log(`  ${tools.length} tools listed`);
  check(tools.length > 20, `only ${tools.length} tools listed`);

  const search = await mcp.call('search_dashboards', { query: 'SSO lab' });
  check(search.ok && search.text.includes('sso-lab'), `search_dashboards: ${search.text}`);
  const datasources = await mcp.call('list_datasources');
  check(
    datasources.ok && datasources.text.includes('prometheus') && datasources.text.includes('testdata'),
    `list_datasources: ${datasources.text}`,
  );
  const dashboard = await mcp.call('get_dashboard_summary', { uid: 'sso-lab' });
  check(dashboard.ok && dashboard.text.includes('Random walk'), `get_dashboard_summary: ${dashboard.text}`);
  const query = await mcp.call('query_prometheus', {
    datasourceUid: 'prometheus',
    expr: 'up{job="prometheus"}',
    startTime: 'now',
    endTime: 'now',
    queryType: 'instant',
  });
  check(query.ok && query.text.includes('prometheus'), `query_prometheus: ${query.text}`);

  const text = `ssoxy lab ${Date.now()}`;
  const created = await mcp.call('create_annotation', { text, tags: ['ssoxy-lab'] });
  check(created.ok, `create_annotation: ${created.text}`);
  const annotations = await mcp.call('get_annotations', { tags: ['ssoxy-lab'] });
  check(annotations.ok && annotations.text.includes(text), `get_annotations: ${annotations.text}`);
  log('  search_dashboards, list_datasources, get_dashboard_summary, query_prometheus, create_annotation and get_annotations returned the lab data');
}

/** Calls a read tool until it succeeds. Returns the seconds it took, or throws after `timeout`. */
async function untilWorks(mcp, timeout) {
  const start = Date.now();
  let last;
  while (Date.now() - start < timeout) {
    last = await mcp.call('search_dashboards', { query: 'SSO lab' });
    if (last.ok && last.text.includes('sso-lab')) return (Date.now() - start) / 1000;
    await sleep(2000);
  }
  throw new Failed(`still failing after ${timeout / 1000}s: ${last.text}`);
}

// --- Scenarios -----------------------------------------------------------------------------------

let browser;
async function freshBrowser({ restoreSession }) {
  await browser?.close();
  await rm(PROFILE, { recursive: true, force: true });
  if (restoreSession) await setRestoreSession();
  browser = await Browser.start();
  return browser;
}

/** Chrome's "On startup: Continue where you left off" (session.restore_on_startup = 1). */
async function setRestoreSession() {
  const file = `${PROFILE}/Default/Preferences`;
  await mkdir(`${PROFILE}/Default`, { recursive: true });
  const prefs = await readFile(file, 'utf8').then(JSON.parse).catch(() => ({}));
  prefs.session = { ...prefs.session, restore_on_startup: 1 };
  await writeFile(file, JSON.stringify(prefs));
}

function describeCookie(c) {
  if (!c) return 'missing';
  const expiry = c.session ? 'session-only' : `expires in ${Math.round((c.expires - Date.now() / 1000) / 3600)}h`;
  return `${expiry}, ${[c.secure && 'Secure', c.httpOnly && 'HttpOnly', c.sameSite && `SameSite=${c.sameSite}`].filter(Boolean).join(', ')}`;
}

/**
 * Logs in through the site and calls the tools through ssoxy. Then logs out in the browser, so the
 * session ssoxy holds is dead too: ssoxy must answer the tool with its log-in message and keep
 * running, and once the user logs in again, the next call must work.
 */
async function toolsAndExpiry(site) {
  const page = await browser.page();
  await login(page, site);
  const attrs = (await browser.cookies(site.url)).find((c) => c.name === site.session);
  log(`  logged in; ${site.session}: ${describeCookie(attrs)}`);
  log(`  on disk after ${await waitOnDisk(site)}s`);
  const mcp = await grafanaMcp(site);
  try {
    await useGrafanaTools(mcp);
    await page.goto(`${site.url}${site.logout}`);
    await sleep(1000);
    const left = (await browser.cookies(site.url)).some((c) => c.name === site.session);
    check(!left, `the browser still has ${site.session} after logging out`);
    const expired = await mcp.call('search_dashboards', { query: 'SSO lab' });
    log(`  after logging out, the tool answered: ${expired.text.slice(0, 200).replaceAll('\n', ' ')}`);
    check(!expired.ok, 'the call still worked after logging out');
    check(/session for \S+ expired: log in/.test(mcp.stderr()), 'ssoxy did not say to log in');
    check(alive(mcp.pid), 'ssoxy stopped');
    const relogin = Date.now();
    const asked = await login(page, site);
    log(`  logged in again (Dex ${asked ? 'asked for the password' : 'remembered the user'})`);
    const secs = await untilWorks(mcp, 120_000);
    log(`  the tool works again ${((Date.now() - relogin) / 1000).toFixed(1)}s after logging in, with the same ssoxy (pid ${mcp.pid})`);
    return { recoveredAfterLoginSecs: Number(((Date.now() - relogin) / 1000).toFixed(1)), retrySecs: secs };
  } finally {
    await mcp.close();
  }
}

/**
 * Where a session-only cookie is, with and without "Continue where you left off": while the browser
 * runs, after it quits, and after it starts again. ssoxy-cookies needs it on disk while the browser
 * runs and after it quits (Windows reads only a closed browser's store), and session restore to keep
 * it across a restart. Without session restore, the restart deletes it; that is only recorded.
 */
async function sessionCookies(site) {
  const out = {};
  const where = (r) => (r.names?.includes(site.session) ? 'on disk' : r.error ? `unreadable: ${r.error}` : 'gone');
  for (const restoreSession of [false, true]) {
    const key = restoreSession ? 'continueWhereYouLeftOff' : 'defaultStartup';
    await freshBrowser({ restoreSession });
    await login(await browser.page(), site);
    const attrs = (await browser.cookies(site.url)).find((c) => c.name === site.session);
    const running = await waitOnDisk(site);
    await browser.close();
    const closed = await onDisk(site);
    browser = await Browser.start();
    await sleep(3000);
    const restarted = await onDisk(site);
    const page = await browser.page();
    const asked = await login(page, site);
    out[key] = {
      cookie: describeCookie(attrs),
      whileRunning: `on disk after ${running}s`,
      afterQuit: where(closed),
      afterRestart: where(restarted),
      restartedBrowserLoggedIn: !asked,
    };
    log(`  ${key}: ${JSON.stringify(out[key])}`);
    check(out[key].afterQuit === 'on disk', `${key}: ${site.session} is not on disk after quitting Chromium`);
  }
  const restored = out.continueWhereYouLeftOff;
  check(
    restored.afterRestart === 'on disk' && restored.restartedBrowserLoggedIn,
    `with "Continue where you left off", the restart lost ${site.session}: ${JSON.stringify(restored)}`,
  );
  return out;
}

/**
 * Grafana rotates grafana_session from the client: once the token is older than the rotation
 * interval, API calls get 401 `session.token.rotate` until something calls
 * POST <sub path>/api/user/auth-tokens/rotate. With the browser closed nothing does, so ssoxy must.
 * Whether the browser, which kept the token from before ssoxy's two rotations, is still logged in
 * is recorded, not checked: Grafana keeps only the token before the current one.
 */
async function rotationBrowserClosed(site) {
  const page = await browser.page();
  await login(page, site);
  await waitOnDisk(site);
  await browser.close();
  browser = undefined;
  const mcp = await grafanaMcp(site);
  const out = {};
  try {
    check((await mcp.call('search_dashboards', { query: 'SSO lab' })).ok, 'the first call failed');
    for (const round of [1, 2]) {
      log(`  waiting ${ROTATION_SECS + 15}s for the session to need rotation (round ${round})`);
      await sleep((ROTATION_SECS + 15) * 1000);
      const r = await mcp.call('search_dashboards', { query: 'SSO lab' });
      out[`afterInterval${round}`] = r.ok ? 'works' : `fails: ${r.text.slice(0, 160)}`;
      log(`  after ${round} interval(s): ${out[`afterInterval${round}`]}`);
    }
    out.ssoxyRotations = rotations(mcp);
    log(`  ssoxy rotated the token ${out.ssoxyRotations} time(s)`);
  } finally {
    await mcp.close();
  }
  // Does the browser, which kept the token from before ssoxy's rotations, still have a session?
  browser = await Browser.start();
  const again = await browser.page();
  out.browserLoggedOut = await login(again, site);
  log(`  the browser ${out.browserLoggedOut ? 'had to log in again' : 'was still logged in'}`);
  check(out.afterInterval1 === 'works' && out.afterInterval2 === 'works', `ssoxy lost the session: ${JSON.stringify(out)}`);
  check(out.ssoxyRotations >= 2, `ssoxy rotated ${out.ssoxyRotations} time(s), not on each interval`);
  return out;
}

/**
 * The browser stays open on a Grafana page, which rotates its own token, while ssoxy keeps calling
 * and rotates its own copy, so each one's token keeps becoming the other's previous one. Both must
 * keep working. Counts how often each rotated: the browser's distinct grafana_session values, and
 * ssoxy's rotations.
 */
async function rotationBrowserOpen(site, minutes = 5) {
  const page = await browser.page();
  await login(page, site);
  await page.goto(`${site.url}/d/sso-lab`);
  await waitOnDisk(site);
  const mcp = await grafanaMcp(site);
  const out = { calls: 0, failures: [] };
  const tokens = new Set(); // the browser's grafana_session values, never logged
  try {
    for (const end = Date.now() + minutes * 60_000; Date.now() < end; await sleep(20_000)) {
      const r = await mcp.call('search_dashboards', { query: 'SSO lab' });
      out.calls++;
      tokens.add((await browser.cookies(site.url)).find((c) => c.name === site.session)?.value);
      if (!r.ok) out.failures.push(`${stamp()} ${r.text.slice(0, 120)}`);
      // Grafana's frontend rotates its own token on schedule; a logged-out tab ends on the login.
      const href = await page.href();
      if (!href.startsWith(site.url) || href.includes('/login')) out.failures.push(`${stamp()} the browser is at ${href}`);
    }
    out.browserRotations = tokens.size - 1;
    out.ssoxyRotations = rotations(mcp);
  } finally {
    await mcp.close();
  }
  out.browserLoggedOut = await login(page, site);
  log(`  ${out.calls} calls, ${out.failures.length} failures${out.failures.length ? `: ${out.failures.join(' | ')}` : ''}`);
  log(`  the browser rotated its token ${out.browserRotations} time(s), ssoxy ${out.ssoxyRotations}`);
  check(!out.failures.length && !out.browserLoggedOut, `rotation broke a session: ${JSON.stringify(out)}`);
  return out;
}

const SCENARIOS = {
  iap: () => toolsAndExpiry(SITES.iap),
  sso: () => toolsAndExpiry(SITES.sso),
  'session-cookies': () => sessionCookies(SITES.iap),
  // Slow: each waits out Grafana's 2-minute rotation interval at least twice.
  'sso-rotation-browser-closed': () => rotationBrowserClosed(SITES.sso),
  'sso-rotation-browser-open': () => rotationBrowserOpen(SITES.sso),
};
const SLOW = ['sso-rotation-browser-closed', 'sso-rotation-browser-open'];

async function waitForLab() {
  const ready = async (url, ok, headers = {}) => {
    for (let i = 0; i < 180; i++) {
      const status = await fetch(url, { headers: { 'X-Requested-With': 'XMLHttpRequest', ...headers } }).then(
        (r) => r.status,
        () => 0,
      );
      if (ok(status)) return;
      await sleep(1000);
    }
    throw new Error(`${url} never came up`);
  };
  await ready('https://dex.lab.test/dex/.well-known/openid-configuration', (s) => s === 200);
  await ready('https://grafana.lab.test/grafana/api/health', (s) => s === 200);
  await ready('https://grafana-iap.lab.test/api/health', (s) => s === 401);
  // Grafana answers before its datasource plugins are registered, so ask each datasource's health
  // directly, as the built-in admin over the internal port.
  const admin = { Authorization: `Basic ${btoa('admin:admin')}` };
  for (const grafana of ['http://grafana:3000/grafana', 'http://grafana-iap:3000'])
    for (const uid of ['prometheus', 'testdata'])
      await ready(`${grafana}/api/datasources/uid/${uid}/health`, (s) => s === 200, admin);
  // query_prometheus needs a first scrape.
  await ready('http://prometheus:9090/api/v1/query?query=up', (s) => s === 200);
  for (let i = 0; i < 60; i++) {
    const r = await (await fetch('http://prometheus:9090/api/v1/query?query=up')).json();
    if (r.data?.result?.length) return;
    await sleep(1000);
  }
  throw new Error('Prometheus scraped nothing in 60s');
}

async function main() {
  const wanted = process.argv.slice(2);
  const names = wanted.length ? wanted : Object.keys(SCENARIOS).filter((n) => !SLOW.includes(n));
  for (const name of names) check(SCENARIOS[name], `no scenario named ${name}; have: ${Object.keys(SCENARIOS).join(', ')}`);
  log('waiting for the lab');
  await waitForLab();
  log(`the lab is up; running ${names.join(', ')}`);
  let timedOut = false;
  for (const name of names) {
    // Each scenario starts from a logged-out browser with "Continue where you left off", unless it
    // sets the browser up itself.
    await freshBrowser({ restoreSession: true });
    log(`${name}: start`);
    const t = Date.now();
    // A hang fails the scenario, so the run still ends and the xtask saves the lab's logs.
    const minutes = SLOW.includes(name) ? 15 : 5;
    const done = new AbortController();
    const timeout = sleep(minutes * 60_000, undefined, { signal: done.signal }).then(
      () => {
        timedOut = true;
        throw new Failed(`still running after ${minutes} minutes`);
      },
      () => {}, // the scenario ended first
    );
    try {
      const detail = await Promise.race([SCENARIOS[name](), timeout]);
      results.push({ name, ok: true, secs: (Date.now() - t) / 1000, detail });
      log(`${name}: PASS (${((Date.now() - t) / 1000).toFixed(1)}s)`);
    } catch (e) {
      results.push({ name, ok: false, secs: (Date.now() - t) / 1000, detail: e.message });
      log(`${name}: FAIL: ${e instanceof Failed ? e.message : e.stack}`);
    } finally {
      done.abort();
    }
    // The timed-out scenario keeps running and shares the browser, so the next ones can't be trusted.
    if (timedOut) break;
  }
  await browser?.close();
  console.log(`\nRESULTS ${JSON.stringify(results, null, 2)}`);
  // Exits even when a timed-out scenario left ssoxy or an MCP server running.
  process.exit(results.every((r) => r.ok) ? 0 : 1);
}

await main();
