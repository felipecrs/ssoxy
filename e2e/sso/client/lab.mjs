// The SSO lab's runner: logs in to the lab's sites in a real Chromium over CDP (or Firefox over
// WebDriver BiDi, with SSOXY_LAB_BROWSER=firefox), the way a user would, then runs the official MCP
// servers through ssoxy and checks what comes back. SSOXY_LAB
// names the lab that is up (`argocd` or `vault`, from compose.<lab>.yaml; the Grafanas' without it). Arguments
// name the scenarios to run; with none, it runs that lab's scenarios not marked slow. See SCENARIOS
// below and docs/e2e-tests.md#the-sso-lab.
import { execFile, spawn } from 'node:child_process';
import { mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { setTimeout as sleep } from 'node:timers/promises';
import { Client } from '@modelcontextprotocol/client';
import { StdioClientTransport } from '@modelcontextprotocol/client/stdio';

// The browser the lab logs in with, as `ssoxy --browser` names it: chromium or firefox.
const BROWSER = process.env.SSOXY_LAB_BROWSER ?? 'chromium';
const FIREFOX_PROFILES = `${process.env.HOME}/.mozilla/firefox`;
const PROFILE = BROWSER === 'firefox' ? `${FIREFOX_PROFILES}/lab` : `${process.env.HOME}/.config/chromium`;
const USER = { login: 'lab@lab.test', password: 'password' }; // dex/config.yaml
// Its ID token is over 4 KB, so Argo CD splits it into argocd.token and argocd.token-1.
const LONG_USER = { login: 'long@lab.test', password: 'password' };
const ROTATION_SECS = 120; // GF_AUTH_TOKEN_ROTATION_INTERVAL_MINUTES in compose.yaml
const ARGOCD_APP = 'guestbook'; // argocd/init.sh

/** What a command gets for `url` through ssoxy: `{url}`, the proxy, with the site's path. */
const proxied = (url) => `{url}${new URL(url).pathname.replace(/\/$/, '')}`;

// What each app's MCP server needs, and how the lab checks it.
const GRAFANA = {
  /** Whether the page is logged in, as its own JavaScript would see it, under the site's sub path. */
  loggedIn: async (page, site) => (await page.status(`${site.url}/api/user`)) === 200,
  mcp: (url) => ['--env', 'GRAFANA_SERVICE_ACCOUNT_TOKEN={token}', '--env', `GRAFANA_URL=${proxied(url)}`, '--', 'mcp-grafana'],
  /** A cheap read, and what its answer contains when it works. */
  probe: ['search_dashboards', { query: 'SSO lab' }, 'sso-lab'],
  useTools: useGrafanaTools,
  ready: waitForGrafanas,
};
const ARGOCD = {
  loggedIn: (page) =>
    page
      .eval(`fetch('/api/v1/session/userinfo').then(r => r.ok ? r.json() : {}).then(j => !!j.loggedIn)`)
      .catch(() => false),
  mcp: (url) => ['--env', 'ARGOCD_API_TOKEN={token}', '--env', `ARGOCD_BASE_URL=${proxied(url)}`, '--', 'argocd-mcp', 'stdio'],
  probe: ['get_application', { applicationName: ARGOCD_APP }, 'argocd-example-apps'],
  useTools: useArgocdTools,
  ready: waitForArgocd,
};

const VAULT_TOKEN = 'lab-agent-token'; // vault/init.sh
/**
 * Vault's clients send Vault's token in X-Vault-Token and never send Authorization, where ssoxy wants
 * its per-run token. Vault's Go client adds the headers of VAULT_HEADERS, a JSON object, to every
 * request, so ssoxy's token goes there.
 */
const VAULT_HEADERS = 'VAULT_HEADERS={"Authorization":"Bearer {token}"}';
/** Vault's address and its own token, with no way to send ssoxy's token: Vault's clients as they are. */
const vaultOnly = (url, token = VAULT_TOKEN) => ['--env', `VAULT_ADDR=${proxied(url)}`, '--env', `VAULT_TOKEN=${token}`];
/** The same with ssoxy's token in VAULT_HEADERS, as the Vault recipe (https://ssoxy.felipecrs.com/recipes/mcp-servers/vault/) says. */
const vaultEnv = (url, token = VAULT_TOKEN) => [...vaultOnly(url, token), '--env', VAULT_HEADERS];
/** ssoxy's token in a variable Vault's clients never read, since ssoxy wants it somewhere. */
const UNREAD_TOKEN = ['--env', 'SSOXY_TOKEN={token}'];
/**
 * ssoxy as the command's HTTP proxy, as the recipes set it (https://ssoxy.felipecrs.com/recipes/mcp-servers/argocd/), and the site's
 * address through it: a name that never resolves (RFC 6761), so a client that skips the proxy stops there.
 */
const PROXY_ENV = ['HTTP_PROXY={proxy}', 'NO_PROXY=', 'no_proxy='].flatMap((e) => ['--env', e]);
const VIA_PROXY = 'http://ssoxy.invalid';
const VAULT = {
  // Behind the IAP stand-in, Vault's own login is a token in the page's local storage: the
  // proxy's cookie is the session.
  loggedIn: async (page, site) => (await page.status(`${site.url}/v1/sys/health`)) === 200,
  mcp: (url) => [...vaultEnv(url), '--', 'vault-mcp-server', 'stdio'],
  probe: ['read_secret', { mount: 'secret', path: 'lab/database' }, 'lab-db-password'],
  // Vault's client prints only the "errors" list of an error body, where ssoxy puts its message,
  // and `ssoxy mcp` answers with the message alone: the session_expired code shows in neither.
  expiredAnswer: /session for \S+ expired; log in/,
  useTools: useVaultTools,
  ready: waitForVault,
};
// The same tools, from the Vault MCP server deployed behind the IAP stand-in (compose.vault.yaml),
// through `ssoxy mcp`.
const VAULT_MCP = {
  ...VAULT,
  loggedIn: async (page, site) => (await page.status(`${site.url}/health`)) === 200,
  ssoxy: (site) => ['mcp', `${site.url}/mcp`, '--method', 'cookies', '--browser', BROWSER],
};

/**
 * An app the user signs in to only at the IAP stand-in, whose command brings its own token: logged in
 * once oauth2-proxy takes the session.
 */
const IAP_ONLY = { loggedIn: async (page, site) => (await page.status(`${site.url}/oauth2/auth`)) === 202 };

const SITES = {
  // Grafana behind the IAP stand-in: the session is the proxy's cookie.
  iap: {
    app: GRAFANA,
    url: 'https://grafana-iap.lab.test',
    session: '__Host-GCP_IAP_AUTH_TOKEN_LAB',
    logout: '/oauth2/sign_out',
  },
  // Grafana's own SSO login, under a sub path: the session is grafana_session.
  sso: { app: GRAFANA, url: 'https://grafana.lab.test/grafana', session: 'grafana_session', logout: '/logout' },
  // Argo CD's own login form, as the local admin: the session is argocd.token, with no expiry.
  argocd: {
    app: ARGOCD,
    url: 'https://argocd.lab.test',
    session: 'argocd.token',
    logout: '/auth/logout',
    signIn: argocdForm,
  },
  // The same Argo CD, with its "Log in via Lab SSO" button.
  'argocd-sso': { app: ARGOCD, url: 'https://argocd.lab.test', session: 'argocd.token', signIn: argocdSso },
  // The same Argo CD behind the IAP stand-in: the IAP cookie, then Argo CD's own.
  'argocd-iap': {
    app: ARGOCD,
    url: 'https://argocd-iap.lab.test',
    session: 'argocd.token',
    iap: '__Host-GCP_IAP_AUTH_TOKEN_LAB',
    signIn: argocdForm,
  },
  // The same Argo CD, signed in to the IAP only: argocd-mcp brings Argo CD's own token.
  'argocd-iap-own-token': {
    app: { ...ARGOCD, ...IAP_ONLY },
    url: 'https://argocd-iap.lab.test',
    session: '__Host-GCP_IAP_AUTH_TOKEN_LAB',
  },
  // Vault behind the IAP stand-in: the session is the proxy's cookie, and Vault's token the client's.
  vault: { app: VAULT, url: 'https://vault.lab.test', session: '__Host-GCP_IAP_AUTH_TOKEN_LAB', logout: '/oauth2/sign_out' },
  'vault-mcp': {
    app: VAULT_MCP,
    url: 'https://vault-mcp.lab.test',
    session: '__Host-GCP_IAP_AUTH_TOKEN_LAB',
    logout: '/oauth2/sign_out',
  },
};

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

// --- A browser driven over a WebSocket: Chromium over CDP, Firefox over WebDriver BiDi ------------

class RemoteBrowser {
  /** Starts the browser and connects to the address `endpoint` finds, once the browser is up. */
  static async launch(cmd, args, endpoint) {
    const proc = spawn(cmd, args, { stdio: ['ignore', 'ignore', 'pipe'] });
    let stderr = '';
    proc.stderr.on('data', (d) => (stderr += d));
    const exited = new Promise((resolve) => proc.on('exit', resolve));
    for (const deadline = Date.now() + 30_000; Date.now() < deadline; await sleep(100)) {
      try {
        const browser = new this(proc, exited, await endpoint());
        await browser.opened;
        return browser;
      } catch {
        if (proc.exitCode !== null) break;
      }
    }
    proc.kill('SIGKILL');
    throw new Error(`${this.name} did not start:\n${stderr}`);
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
      // CDP's errors are objects; WebDriver BiDi's a code, with the message beside it.
      if (msg.id) this.settle(msg.id, msg.error && (msg.error.message ?? `${msg.error}: ${msg.message}`), msg.result);
    };
    // A dropped connection fails the calls still waiting, rather than leaving them to hang the run.
    this.ws.onclose = () => {
      for (const id of [...this.pending.keys()]) this.settle(id, `the connection to ${this.constructor.name} closed`);
    };
  }

  /** One call. The browser must answer within a minute, or the call fails. */
  send(method, params = {}, sessionId) {
    const id = this.next++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => this.settle(id, 'no answer within 60s'), 60_000);
      this.pending.set(id, { resolve, reject, method, timer });
      if (this.ws.readyState === WebSocket.OPEN) this.ws.send(JSON.stringify({ id, method, params, sessionId }));
      else this.settle(id, `the connection to ${this.constructor.name} is closed`);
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

  /** Quits the way a user does, so the browser writes its cookie store and exits cleanly; kills it if it hangs. */
  async close(command) {
    await this.send(command).catch(() => {});
    if (!(await Promise.race([this.exited.then(() => true), sleep(30_000, false)]))) {
      this.proc.kill('SIGKILL');
      await this.exited;
    }
  }
}

// --- Chromium over CDP ---------------------------------------------------------------------------

class Chromium extends RemoteBrowser {
  static start() {
    const args = [
      '--headless',
      '--no-sandbox',
      '--password-store=basic',
      `--user-data-dir=${PROFILE}`,
      '--remote-debugging-port=9222',
      '--no-first-run',
      '--no-default-browser-check',
      'about:blank',
    ];
    return this.launch('chromium', args, async () => {
      const version = await (await fetch('http://127.0.0.1:9222/json/version')).json();
      return version.webSocketDebuggerUrl;
    });
  }

  async page() {
    const { targetId } = await this.send('Target.createTarget', { url: 'about:blank' });
    const { sessionId } = await this.send('Target.attachToTarget', { targetId, flatten: true });
    return new Page(this, sessionId);
  }

  /** Every cookie the browser holds for `url`, with its attributes (values stay here). */
  async cookies(url) {
    const { cookies } = await this.send('Storage.getCookies');
    return onHost(url, cookies);
  }

  close() {
    return super.close('Browser.close');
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

  /** Types into a field the way a user does, so a React form sees it. */
  async type(selector, text) {
    await this.eval(`document.querySelector(${JSON.stringify(selector)}).focus()`);
    await this.browser.send('Input.insertText', { text }, this.sessionId);
  }

  /** The app's own view of the session: the status of `url` as the page's JavaScript would ask. */
  status(url) {
    return this.eval(
      `fetch(${JSON.stringify(url)}, {headers: {'X-Requested-With': 'XMLHttpRequest'}}).then(r => r.status)`,
    ).catch(() => 0);
  }
}

const onHost = (url, cookies) => {
  const host = new URL(url).hostname;
  return cookies.filter((c) => host === c.domain.replace(/^\./, '') || host.endsWith(c.domain));
};

// --- Firefox over WebDriver BiDi ------------------------------------------------------------------

class Firefox extends RemoteBrowser {
  static async start() {
    await mkdir(PROFILE, { recursive: true });
    // Firefox trusts the certificates in its profile, not the user's NSS database Chromium reads.
    const db = `sql:${PROFILE}`;
    if ((await run('certutil', ['-d', db, '-L', '-n', 'ssoxy-lab'])).code !== 0) {
      await run('certutil', ['-d', db, '-N', '--empty-password']);
      const ca = '/usr/local/share/ca-certificates/ssoxy-lab.crt'; // entrypoint.sh
      await run('certutil', ['-d', db, '-A', '-t', 'C,,', '-n', 'ssoxy-lab', '-i', ca]);
    }
    // Firefox's list of profiles. With no [Install...] section, ssoxy reads every profile in
    // it, here just the lab's.
    const ini = '[Profile0]\nName=lab\nIsRelative=1\nPath=lab\nDefault=1\n\n[General]\nStartWithLastProfile=1\nVersion=2\n';
    await writeFile(`${FIREFOX_PROFILES}/profiles.ini`, ini);
    // Firefox names the port it picked here.
    const server = `${PROFILE}/WebDriverBiDiServer.json`;
    await rm(server, { force: true });
    const args = ['--headless', '--no-remote', '--remote-debugging-port', '0', '--profile', PROFILE];
    const browser = await this.launch('firefox-esr', args, async () => {
      const { ws_host, ws_port } = JSON.parse(await readFile(server, 'utf8'));
      return `ws://${ws_host}:${ws_port}/session`;
    });
    await browser.send('session.new', { capabilities: {} });
    return browser;
  }

  async page() {
    const { context } = await this.send('browsingContext.create', { type: 'tab' });
    return new FirefoxPage(this, context);
  }

  async cookies(url) {
    const { cookies } = await this.send('storage.getCookies', {});
    const plain = cookies.map((c) => ({ ...c, value: c.value.value, session: c.expiry === undefined, expires: c.expiry }));
    return onHost(url, plain);
  }

  close() {
    return super.close('browser.close');
  }
}

/** A Firefox tab. Its browsing context's ID stands where a Chromium page has its session's. */
class FirefoxPage extends Page {
  async eval(expression) {
    // As JSON, which comes back as a plain string.
    const { result, exceptionDetails } = await this.browser.send('script.evaluate', {
      expression: `Promise.resolve(${expression}).then(JSON.stringify)`,
      target: { context: this.sessionId },
      awaitPromise: true,
    });
    if (exceptionDetails) throw new Error(exceptionDetails.text);
    return result.type === 'string' ? JSON.parse(result.value) : undefined;
  }

  async goto(url) {
    const go = () => this.browser.send('browsingContext.navigate', { context: this.sessionId, url, wait: 'none' });
    // A navigation the page starts itself aborts ours: Grafana reloads with `?chunkNotFound=true`
    // when, after a logout, a script chunk gets a 401. Chromium's Page.navigate reports that only in
    // its result, so go again once that navigation has started. Once was not enough: the grafana
    // scenario under Firefox failed with this error in 5 of the 6 runs of the week of 2026-12-09
    // that it failed in at all, and the retry's own navigation was aborted the same way.
    for (let tries = 0; ; tries++) {
      try {
        await go();
        break;
      } catch (e) {
        if (!e.message.includes('NS_BINDING_ABORTED') || tries >= 4) throw e;
        await sleep(500);
      }
    }
    await sleep(300);
  }

  async type(selector, text) {
    await this.eval(`document.querySelector(${JSON.stringify(selector)}).focus()`);
    const keys = [...text].flatMap((value) => [{ type: 'keyDown', value }, { type: 'keyUp', value }]);
    const actions = [{ type: 'key', id: 'keyboard', actions: keys }];
    await this.browser.send('input.performActions', { context: this.sessionId, actions });
  }
}

const Browser = BROWSER === 'firefox' ? Firefox : Chromium;

/**
 * Goes to the site and logs in the way a user does: fills in Dex's form if the site sends us there,
 * and signs in on the site's own login page if it has one. Returns whether it had to do either.
 */
async function login(page, site, user = USER) {
  await page.goto(`${site.url}/`);
  let dex = false;
  let signedIn = false;
  for (const deadline = Date.now() + 60_000; Date.now() < deadline; await sleep(250)) {
    const href = await page.href();
    if (href.startsWith('https://dex.lab.test/dex/auth')) {
      dex ||= await submitDex(page, user);
    } else if (href.startsWith(site.url)) {
      if (await site.app.loggedIn(page, site)) return dex || signedIn;
      if (site.signIn && !signedIn && href.includes('/login')) signedIn = await site.signIn(page).catch(() => false);
    }
  }
  throw new Failed(`could not log in to ${site.url}; the page is at ${await page.href()}`);
}

/** Fills in and submits Dex's login form once. Returns whether it did. */
function submitDex(page, user) {
  return page
    .eval(
      `(() => {
        const login = document.querySelector('#login');
        if (!login || login.dataset.lab) return false;
        login.dataset.lab = 'submitted';
        login.value = ${JSON.stringify(user.login)};
        document.querySelector('#password').value = ${JSON.stringify(user.password)};
        login.form.submit();
        return true;
      })()`,
    )
    .catch(() => false);
}

/** Argo CD's own login form, as the local admin (argocd/init.sh). Returns whether it signed in. */
async function argocdForm(page) {
  if (!(await page.eval(`!!document.querySelector('input[name=password]')`))) return false;
  await page.type('input[name=username]', 'admin');
  await page.type('input[name=password]', 'password');
  await page.eval(`document.querySelector('button[type=submit]').click()`);
  return true;
}

/** Argo CD's "Log in via Lab SSO" button, which leads to Dex. */
function argocdSso(page) {
  return page.eval(`(() => { const a = document.querySelector('a[href^="auth/login"]'); a?.click(); return !!a; })()`);
}

// --- ssoxy and the MCP servers -------------------------------------------------------------------

function run(cmd, args, env = {}) {
  return new Promise((resolve) =>
    execFile(cmd, args, { timeout: 30_000, env: { ...process.env, ...env } }, (error, stdout, stderr) =>
      resolve({ code: error ? (error.code ?? 1) : 0, stdout, stderr }),
    ),
  );
}

/** The cookie names `ssoxy cookies` reads from the browser's store, or null with its error. */
async function onDisk(site) {
  const r = await run('ssoxy', ['cookies', site.url, '--method', 'cookies', '--browser', BROWSER]);
  return r.code === 0 ? { names: r.stdout.split('\n').filter(Boolean) } : { error: r.stderr.trim() };
}

/** Waits until the site's session cookie is in the browser's store on disk. Returns the seconds it took. */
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

/**
 * Starts the site's MCP server through `ssoxy run <site> --mcp` (or the app's own ssoxy
 * command), as an MCP host set up by the recipes would, over stdio, with `env` added to the host's
 * environment.
 */
async function appMcp(site, env = {}) {
  const transport = new StdioClientTransport({
    command: 'ssoxy',
    args: site.app.ssoxy?.(site) ?? ['run', site.url, '--method', 'cookies', '--browser', BROWSER, '--mcp', ...site.app.mcp(site.url)],
    env: { ...process.env, ...env },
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
  const call = async (name, args = {}) => {
    try {
      const r = await client.callTool({ name, arguments: args });
      const text = (r.content ?? []).map((c) => c.text ?? '').join('\n');
      return { ok: !r.isError, text };
    } catch (e) {
      // `ssoxy mcp` answers a call it can't pass on with a JSON-RPC error.
      if (typeof e.code !== 'number') throw e;
      return { ok: false, text: e.message };
    }
  };
  return {
    client,
    pid: transport.pid,
    stderr: () => stderr,
    call,
    /** The app's cheap read; `ok` only when it returned the lab's data. */
    async probe() {
      const [name, args, expect] = site.app.probe;
      const r = await call(name, args);
      return { ...r, ok: r.ok && r.text.includes(expect) };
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

const json = (text) => {
  try {
    return JSON.parse(text);
  } catch {
    return undefined;
  }
};

/**
 * Read tools, and a sync, through ssoxy. argocd-mcp hands back whatever Argo CD answers, errors
 * included, so the sync counts only once Argo CD reports the operation it started as succeeded.
 */
async function useArgocdTools(mcp) {
  const { tools } = await mcp.client.listTools();
  log(`  ${tools.length} tools listed`);
  check(tools.some((t) => t.name === 'sync_application'), `no sync_application among ${tools.map((t) => t.name)}`);

  const app = { applicationName: ARGOCD_APP };
  const apps = await mcp.call('list_applications');
  check(apps.ok && apps.text.includes(`"name":"${ARGOCD_APP}"`), `list_applications: ${apps.text.slice(0, 300)}`);
  const got = await mcp.call('get_application', app);
  check(got.ok && got.text.includes('argocd-example-apps'), `get_application: ${got.text.slice(0, 300)}`);

  const since = Math.floor(Date.now() / 1000) * 1000; // operationState.startedAt has whole seconds
  const sync = await mcp.call('sync_application', app);
  const operation = json(sync.text)?.operation;
  check(sync.ok && operation?.sync, `sync_application started no sync: ${sync.text.slice(0, 300)}`);
  const user = operation.initiatedBy?.username;
  check(user, `the sync names no user: ${JSON.stringify(operation)}`);
  let state;
  for (const deadline = Date.now() + 120_000; Date.now() < deadline; await sleep(2000)) {
    state = json((await mcp.call('get_application', app)).text)?.status?.operationState;
    if (Date.parse(state?.startedAt) >= since && state.phase !== 'Running') break;
  }
  check(
    Date.parse(state?.startedAt) >= since && state.phase === 'Succeeded',
    `the sync ended ${state?.phase ?? 'never'} (started ${state?.startedAt}): ${state?.message}`,
  );
  log(`  list_applications and get_application returned the lab data; the sync ${user} started succeeded`);
  return { user };
}

/**
 * Lists, reads and a write through ssoxy, then a read Vault's policy denies: Vault's own 403 must
 * reach the model as Vault sent it, and ssoxy must not take it for an expired session.
 */
async function useVaultTools(mcp) {
  const { tools } = await mcp.client.listTools();
  log(`  ${tools.length} tools listed`);
  check(tools.some((t) => t.name === 'write_secret'), `no write_secret among ${tools.map((t) => t.name)}`);

  const mounts = await mcp.call('list_mounts');
  check(mounts.ok && mounts.text.includes('secret'), `list_mounts: ${mounts.text.slice(0, 300)}`);
  const list = await mcp.call('list_secrets', { mount: 'secret', path: 'lab' });
  check(list.ok && list.text.includes('database') && list.text.includes('api'), `list_secrets: ${list.text.slice(0, 300)}`);
  const read = await mcp.call('read_secret', { mount: 'secret', path: 'lab/database' });
  check(read.ok && read.text.includes('lab-db-password'), `read_secret: ${read.text.slice(0, 300)}`);

  const value = `ssoxy lab ${Date.now()}`;
  const write = await mcp.call('write_secret', { mount: 'secret', path: 'lab/written', key: 'note', value });
  check(write.ok, `write_secret: ${write.text.slice(0, 300)}`);
  const back = await mcp.call('read_secret', { mount: 'secret', path: 'lab/written' });
  check(back.ok && back.text.includes(value), `read_secret after write_secret: ${back.text.slice(0, 300)}`);

  const denied = await mcp.call('read_secret', { mount: 'secret', path: 'admin/root' });
  log(`  a read the policy denies answered: ${denied.text.slice(0, 200).replaceAll('\n', ' ')}`);
  check(!denied.ok && denied.text.includes('permission denied'), `read_secret of secret/admin/root: ${denied.text.slice(0, 300)}`);
  check(!/expired: log in/.test(mcp.stderr()), "ssoxy took Vault's permission denied for an expired session");
  log('  list_mounts, list_secrets, read_secret and write_secret returned the lab data');
}

/** Calls the app's cheap read until it works. Returns the seconds it took, or throws after `timeout`. */
async function untilWorks(mcp, timeout) {
  const start = Date.now();
  let last;
  while (Date.now() - start < timeout) {
    last = await mcp.probe();
    if (last.ok) return (Date.now() - start) / 1000;
    await sleep(2000);
  }
  throw new Failed(`still failing after ${timeout / 1000}s: ${last.text.slice(0, 200)}`);
}

// --- Scenarios -----------------------------------------------------------------------------------

let browser;
async function freshBrowser({ restoreSession }) {
  await browser?.close();
  // The browser's helper processes can outlive it for a moment and still write into the profile.
  await rm(PROFILE, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  if (restoreSession) await setRestoreSession();
  browser = await Browser.start();
  return browser;
}

/**
 * Chrome's "On startup: Continue where you left off" (session.restore_on_startup = 1), or Firefox's
 * "Open previous windows and tabs" (browser.startup.page = 3).
 */
async function setRestoreSession() {
  if (BROWSER === 'firefox') {
    await mkdir(PROFILE, { recursive: true });
    await writeFile(`${PROFILE}/user.js`, 'user_pref("browser.startup.page", 3);\n');
    return;
  }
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

/** The session cookie as the browser holds it, and whether the app split it into several. */
async function describeSession(site) {
  const parts = (await browser.cookies(site.url)).filter(
    (c) => c.name === site.session || c.name.startsWith(`${site.session}-`),
  );
  return `${describeCookie(parts[0])}${parts.length > 1 ? `, split into ${parts.length} cookies` : ''}`;
}

/**
 * Logs in through the site, waits for the browser to write the session to disk, and runs the app's
 * tools through ssoxy. Returns the page and the MCP server, still running.
 */
async function loginAndTools(site, user) {
  const page = await browser.page();
  await login(page, site, user);
  const cookie = await describeSession(site);
  log(`  logged in; ${site.session}: ${cookie}`);
  log(`  on disk after ${await waitOnDisk(site)}s`);
  if (site.iap) await waitOnDisk({ ...site, session: site.iap });
  const mcp = await appMcp(site);
  try {
    await site.app.useTools(mcp);
  } catch (e) {
    await mcp.close();
    throw e;
  }
  return { page, mcp, cookie };
}

async function tools(site, user) {
  const { mcp, cookie } = await loginAndTools(site, user);
  await mcp.close();
  return { cookie };
}

/**
 * Runs the tools, then logs out in the browser, so the session ssoxy holds is dead too: ssoxy must
 * answer the tool with its log-in message and keep running, and once the user logs in again, the
 * next call must work.
 */
async function toolsAndExpiry(site) {
  const { page, mcp } = await loginAndTools(site);
  try {
    await page.goto(`${site.url}${site.logout}`);
    await sleep(1000);
    // Argo CD empties its cookie rather than deleting it.
    const left = (await browser.cookies(site.url)).some((c) => c.name === site.session && c.value);
    check(!left, `the browser still has ${site.session} after logging out`);
    const expired = await mcp.probe();
    log(`  after logging out, the tool answered: ${expired.text.slice(0, 200).replaceAll('\n', ' ')}`);
    // ssoxy answers with its JSON error: argocd-mcp (which ignores the status code) returns it as a
    // result, and mcp-grafana as an error. Either way, the text carries it, in the form the app
    // names when its client shows only part of it.
    const told =
      site.app.expiredAnswer?.test(expired.text) ??
      (expired.text.includes('session_expired') && expired.text.includes('log in'));
    check(told, 'the call after logging out did not say the session expired');
    check(/session for \S+ expired: log in/.test(mcp.stderr()), 'ssoxy did not say to log in');
    check(alive(mcp.pid), 'ssoxy stopped');
    const relogin = Date.now();
    const signedIn = await login(page, site);
    log(`  logged in again${signedIn ? '' : ', without being asked'}`);
    const secs = await untilWorks(mcp, 120_000);
    log(`  the tool works again ${((Date.now() - relogin) / 1000).toFixed(1)}s after logging in, with the same ssoxy (pid ${mcp.pid})`);
    return { recoveredAfterLoginSecs: Number(((Date.now() - relogin) / 1000).toFixed(1)), retrySecs: secs };
  } finally {
    await mcp.close();
  }
}

/**
 * Where a session-only cookie is, with and without "Continue where you left off": while the browser
 * runs, after it quits, and after it starts again. ssoxy needs it on disk while the browser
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
    const cookie = await describeSession(site);
    const running = await waitOnDisk(site);
    await browser.close();
    const closed = await onDisk(site);
    browser = await Browser.start();
    await sleep(3000);
    const restarted = await onDisk(site);
    const page = await browser.page();
    const asked = await login(page, site);
    out[key] = {
      cookie,
      whileRunning: `on disk after ${running}s`,
      afterQuit: where(closed),
      afterRestart: where(restarted),
      restartedBrowserLoggedIn: !asked,
    };
    log(`  ${key}: ${JSON.stringify(out[key])}`);
    check(out[key].afterQuit === 'on disk', `${key}: ${site.session} is not on disk after quitting ${Browser.name}`);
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
  const mcp = await appMcp(site);
  const out = {};
  try {
    check((await mcp.probe()).ok, 'the first call failed');
    for (const round of [1, 2]) {
      log(`  waiting ${ROTATION_SECS + 15}s for the session to need rotation (round ${round})`);
      await sleep((ROTATION_SECS + 15) * 1000);
      const r = await mcp.probe();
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
  const mcp = await appMcp(site);
  const out = { calls: 0, failures: [] };
  const tokens = new Set(); // the browser's grafana_session values, never logged
  try {
    for (const end = Date.now() + minutes * 60_000; Date.now() < end; await sleep(20_000)) {
      const r = await mcp.probe();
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

/**
 * Argo CD renews a local user's token on any API call in its last 5 minutes, with a Set-Cookie. With
 * 6-minute sessions and the browser closed, only ssoxy can keep the session alive, well past the
 * expiry of the token the browser wrote.
 */
async function renewal(site, minutes = 8) {
  const page = await browser.page();
  await login(page, site);
  // With the default 24h session nothing would expire during the run, and the scenario would prove nothing.
  const token = (await browser.cookies(site.url)).find((c) => c.name === site.session).value;
  const { iat, exp } = JSON.parse(Buffer.from(token.split('.')[1], 'base64url'));
  log(`  the browser's token lasts ${exp - iat}s`);
  check(exp - iat < minutes * 60 - 60, 'the session outlasts the run: start the lab with ARGOCD_SESSION_DURATION=6m');
  await waitOnDisk(site);
  await browser.close();
  browser = undefined;
  const mcp = await appMcp(site);
  const out = { calls: 0, failures: [] };
  try {
    for (const end = Date.now() + minutes * 60_000; Date.now() < end; await sleep(30_000)) {
      const r = await mcp.probe();
      out.calls++;
      if (!r.ok) out.failures.push(`${stamp()} ${r.text.slice(0, 120)}`);
    }
  } finally {
    await mcp.close();
  }
  log(`  ${out.calls} calls over ${minutes} minutes, ${out.failures.length} failures${out.failures.length ? `: ${out.failures.join(' | ')}` : ''}`);
  check(!out.failures.length, 'ssoxy lost the session');
  return out;
}

/**
 * Logs out in the browser once ssoxy holds a renewed token. Argo CD's logout revokes only the token
 * the browser sends, so ssoxy's must keep working: logging out in the browser doesn't cut it off.
 */
async function logoutAfterRenewal(site) {
  const page = await browser.page();
  await login(page, site);
  const token = (await browser.cookies(site.url)).find((c) => c.name === site.session).value;
  const { iat, exp } = JSON.parse(Buffer.from(token.split('.')[1], 'base64url'));
  check(exp - iat <= 360, 'the session must be short enough to renew soon: start the lab with ARGOCD_SESSION_DURATION=6m');
  await waitOnDisk(site);
  // Otherwise the web UI's own calls renew the browser's token, and the logout sends that one.
  await page.goto('about:blank');
  const mcp = await appMcp(site);
  try {
    // Argo CD renews a token on a call in its last 5 minutes.
    await sleep(Math.max(0, (exp - 295) * 1000 - Date.now()));
    check((await mcp.probe()).ok, 'the call that renews the token failed');
    await page.goto(`${site.url}${site.logout}`);
    await sleep(1000);
    const headers = { Authorization: `Bearer ${token}` };
    const browserToken = await (await fetch(`${site.url}/api/v1/session/userinfo`, { headers })).json();
    check(!browserToken.loggedIn, "the browser's token still works after logging out");
    check((await mcp.probe()).ok, 'ssoxy lost the session when the browser logged out');
    // And after Chromium writes the emptied cookie to disk.
    await sleep(40_000);
    check((await mcp.probe()).ok, 'ssoxy lost the session once the logout reached the disk');
    log("  after the browser logged out, Argo CD rejects the browser's token, and ssoxy's renewed one still works");
    return { worksAfterLogout: true };
  } finally {
    await mcp.close();
  }
}

/** A command's exit code and the first lines of its output, without ssoxy's own lines. */
const outcome = (r) =>
  `exit ${r.code}: ${`${r.stdout}\n${r.stderr}`.split('\n').filter((l) => l.trim() && !l.startsWith('ssoxy')).join(' ').slice(0, 400)}`;

/**
 * Runs `command` through `ssoxy run <site>` with `ssoxyArgs` and `env` added to the environment,
 * and waits for it to end.
 */
const ssoxyRun = (site, ssoxyArgs, command, env) =>
  run('ssoxy', ['run', site.url, '--method', 'cookies', '--browser', BROWSER, ...ssoxyArgs, '--', ...command], env);

/**
 * The vault CLI through `ssoxy run`, with ssoxy's token in VAULT_HEADERS: a read, a write, a list,
 * and a read Vault's policy denies; without VAULT_HEADERS, the CLI must print ssoxy's refusal. Then
 * `vault login -method=oidc` through ssoxy against Dex, finished in the same Chromium, must give a token
 * that reads the lab's secrets. Last, after logging out, the CLI must print ssoxy's word to log in.
 */
async function vaultCli(site) {
  const page = await browser.page();
  await login(page, site);
  await waitOnDisk(site);
  const kv = (...args) => ssoxyRun(site, vaultEnv(site.url), ['vault', 'kv', ...args]);

  const got = await kv('get', '-format=json', 'secret/lab/database');
  check(got.code === 0 && got.stdout.includes('lab-db-password'), `vault kv get: ${outcome(got)}`);
  const value = `ssoxy-lab-${Date.now()}`;
  const put = await kv('put', 'secret/lab/cli', `note=${value}`);
  check(put.code === 0, `vault kv put: ${outcome(put)}`);
  const list = await kv('list', '-format=json', 'secret/lab');
  check(list.code === 0 && list.stdout.includes('"cli"'), `vault kv list: ${outcome(list)}`);
  const denied = await kv('get', 'secret/admin/root');
  log(`  a read the policy denies: ${outcome(denied)}`);
  check(denied.code !== 0 && denied.stderr.includes('permission denied'), `vault kv get secret/admin/root: ${outcome(denied)}`);
  check(!/expired: log in/.test(denied.stderr), "ssoxy took Vault's permission denied for an expired session");
  log('  vault kv get, put and list worked');
  // Without VAULT_HEADERS, ssoxy refuses the call, and Vault's client prints why.
  const refused = await ssoxyRun(site, [...vaultOnly(site.url), ...UNREAD_TOKEN], ['vault', 'kv', 'get', 'secret/lab/database']);
  log(`  without ssoxy's token: ${outcome(refused)}`);
  check(refused.stderr.includes('ssoxy: missing or wrong token'), `vault kv get without ssoxy's token: ${outcome(refused)}`);

  // `vault login -method=oidc` prints Dex's URL, listens on localhost:8250 for the browser to come
  // back from Dex, and trades the code for a Vault token, all its calls to Vault going through ssoxy.
  const loginArgs = ['vault', 'login', '-method=oidc', '-token-only', 'skip_browser=true'];
  const cli = spawn(
    'ssoxy',
    ['run', site.url, '--method', 'cookies', '--browser', BROWSER, '--env', `VAULT_ADDR=${proxied(site.url)}`, '--env', VAULT_HEADERS, '--', ...loginArgs],
    { stdio: ['ignore', 'pipe', 'pipe'] },
  );
  let stdout = '';
  let stderr = '';
  cli.stdout.on('data', (d) => (stdout += d));
  cli.stderr.on('data', (d) => (stderr += d));
  const exited = new Promise((resolve) => cli.on('exit', resolve));
  try {
    let url;
    for (const deadline = Date.now() + 30_000; !url && Date.now() < deadline; await sleep(250))
      url = stderr.match(/https:\/\/dex\.lab\.test\/dex\/auth\S+/)?.[0];
    check(url, `vault login printed no Dex URL: ${stderr.slice(0, 400)}`);
    await page.goto(url);
    for (const deadline = Date.now() + 30_000; cli.exitCode === null && Date.now() < deadline; await sleep(250))
      if ((await page.href()).startsWith('https://dex.lab.test/dex/auth')) await submitDex(page, USER);
    const code = await Promise.race([exited, sleep(30_000, 'still running')]);
    check(code === 0, `vault login -method=oidc ended with ${code}: ${stderr.slice(0, 400)}`);
  } finally {
    cli.kill();
  }
  const token = stdout.trim();
  const oidc = await ssoxyRun(site, vaultEnv(site.url, token), ['vault', 'kv', 'get', '-format=json', 'secret/lab/database']);
  check(oidc.code === 0 && oidc.stdout.includes('lab-db-password'), `vault kv get with the OIDC token: ${outcome(oidc)}`);
  log('  vault login -method=oidc through ssoxy gave a token that reads the lab secrets');

  // Logged out of the IAP, the CLI prints ssoxy's word to log in.
  await page.goto(`${site.url}${site.logout}`);
  const expired = await kv('get', 'secret/lab/database');
  log(`  after logging out: ${outcome(expired)}`);
  check(/Code: 401[\s\S]*session for \S+ expired; log in/.test(expired.stderr), `vault kv get after logging out: ${outcome(expired)}`);
  return { denied: outcome(denied), refused: outcome(refused), expired: outcome(expired) };
}

/**
 * What the vault CLI and the Vault MCP server do through ssoxy when configured the obvious way, with
 * no way to send ssoxy's token: recorded, not checked.
 */
async function vaultNoAuthorization(site) {
  const page = await browser.page();
  await login(page, site);
  await waitOnDisk(site);
  const get = ['vault', 'kv', 'get', 'secret/lab/database'];
  const out = {};
  // ssoxy's token in VAULT_TOKEN, which Vault's clients send as X-Vault-Token.
  out.cliTokenInVaultToken = outcome(await ssoxyRun(site, ['--env', 'VAULT_TOKEN={token}', '--env', `VAULT_ADDR=${proxied(site.url)}`], get));
  // Vault's token in VAULT_TOKEN, and ssoxy's in a variable the CLI never reads.
  out.cliVaultTokenAndSsoxyToken = outcome(await ssoxyRun(site, [...vaultOnly(site.url), ...UNREAD_TOKEN], get));
  // The same, letting requests without Authorization through without the session.
  out.cliAllowAnonymous = outcome(await ssoxyRun(site, ['--allow-anonymous', ...vaultOnly(site.url), ...UNREAD_TOKEN], get));
  const mcp = await appMcp({ ...site, app: { ...VAULT, mcp: (url) => [...vaultOnly(url), ...UNREAD_TOKEN, '--', 'vault-mcp-server', 'stdio'] } });
  try {
    const r = await mcp.call('read_secret', { mount: 'secret', path: 'lab/database' });
    out.mcpVaultTokenAndSsoxyToken = `${r.ok ? 'ok' : 'error'}: ${r.text.slice(0, 400)}`;
  } finally {
    await mcp.close();
  }
  // The other way in: ssoxy's token as VAULT_ADDR's user info, which Go's HTTP client sends as Basic
  // auth. It works, but Vault's client writes the URL, user info and all, into each error.
  const inAddr = ['sh', '-c', 'VAULT_ADDR="http://ssoxy:$SSOXY_TOKEN@${VAULT_ADDR#http://}" exec "$@"', 'sh'];
  out.cliTokenInAddr = outcome(await ssoxyRun(site, [...vaultOnly(site.url), ...UNREAD_TOKEN], [...inAddr, ...get]));
  out.cliTokenInAddrDenied = outcome(await ssoxyRun(site, [...vaultOnly(site.url), ...UNREAD_TOKEN], [...inAddr, 'vault', 'kv', 'get', 'secret/admin/root']));
  for (const [k, v] of Object.entries(out)) log(`  ${k}: ${v.replaceAll('\n', ' ')}`);
  return out;
}

// --- The command's own Authorization (docs/adr/0013-proxy-authorization.md) ----------------------

/**
 * mcp-grafana with a service account token of its own, against Grafana's SSO login: ssoxy's token goes
 * in Proxy-Authorization through GRAFANA_EXTRA_HEADERS, and the service account's in Authorization.
 * Grafana checks a token before the session, so the annotation must name the service account, not the
 * lab user the session belongs to. Without ssoxy's token, the same search must get ssoxy's 403.
 */
async function grafanaOwnToken(site) {
  const page = await browser.page();
  await login(page, site);
  await waitOnDisk(site);
  // As the built-in admin over the internal port, as a Grafana admin would hand one out.
  const admin = { Authorization: `Basic ${btoa('admin:admin')}`, 'Content-Type': 'application/json' };
  const api = (path, body) =>
    fetch(`http://grafana:3000/grafana/api${path}`, { method: 'POST', headers: admin, body: JSON.stringify(body) }).then((r) => r.json());
  const account = await api('/serviceaccounts', { name: `ssoxy-lab-${Date.now()}`, role: 'Editor' });
  const { key } = await api(`/serviceaccounts/${account.id}/tokens`, { name: 'lab' });
  check(account.login && key, `no service account token: ${JSON.stringify(account)}`);
  const own = { GRAFANA_SERVICE_ACCOUNT_TOKEN: key };
  const headers = 'GRAFANA_EXTRA_HEADERS={"Proxy-Authorization":"Bearer {token}"}';
  const grafana = (extra) => ({ ...site, app: { ...GRAFANA, mcp: (url) => ['--env', `GRAFANA_URL=${proxied(url)}`, ...extra, '--', 'mcp-grafana'] } });

  const mcp = await appMcp(grafana(['--env', headers]), own);
  try {
    const text = `ssoxy lab own token ${Date.now()}`;
    const created = await mcp.call('create_annotation', { text, tags: ['ssoxy-own-token'] });
    check(created.ok, `create_annotation: ${created.text}`);
    const got = await mcp.call('get_annotations', { tags: ['ssoxy-own-token'] });
    // mcp-grafana 2.5.0 answers {"Payload": [...]}.
    const mine = json(got.text)?.Payload?.find?.((a) => a.text === text);
    check(got.ok && mine, `get_annotations: ${got.text.slice(0, 300)}`);
    check(mine.login === account.login, `the annotation names ${mine.login}, not the service account ${account.login}`);
    log(`  mcp-grafana's annotation names its service account, ${mine.login}`);
    const search = await mcp.call('search_dashboards', { query: 'SSO lab' });
    check(search.ok, `search_dashboards: ${search.text.slice(0, 300)}`);
  } finally {
    await mcp.close();
  }
  const refused = await appMcp(grafana(UNREAD_TOKEN), own);
  try {
    const r = await refused.call('search_dashboards', { query: 'SSO lab' });
    log(`  without ssoxy's token: ${r.text.slice(0, 200).replaceAll('\n', ' ')}`);
    // mcp-grafana shows a 403 on /search without its body, so ssoxy's message doesn't reach the text;
    // the same call worked above with ssoxy's token.
    check(!r.ok && /status 403/.test(r.text), `search_dashboards without ssoxy's token: ${r.text.slice(0, 300)}`);
  } finally {
    await refused.close();
  }
  return { serviceAccount: account.login };
}

/**
 * Argo CD behind the IAP stand-in, signed in to the IAP only, with the local admin's token held by the
 * tools. argocd-mcp takes ssoxy as its HTTP proxy through {proxy}, which Node's fetch takes with
 * NODE_USE_ENV_PROXY, and reaches the site at http://; curl sends ssoxy's token in Proxy-Authorization.
 * Both must act as the admin, since the browser holds no Argo CD session, and without ssoxy's token
 * ssoxy must refuse curl.
 */
async function argocdOwnToken(site) {
  const page = await browser.page();
  await login(page, site);
  await waitOnDisk(site);
  const session = await fetch('https://argocd.lab.test/api/v1/session', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ username: 'admin', password: 'password' }),
  }).then((r) => r.json());
  check(session.token, `no Argo CD token: ${JSON.stringify(session)}`);
  const own = `Bearer ${session.token}`;
  // A proxy the user's shell sets in the lowercase http_proxy, which curl, Python and Node prefer.
  const corp = await loggingProxy();
  const argocdMcp = (...ssoxyArgs) =>
    appMcp(
      { ...site, app: { ...site.app, mcp: () => [...ssoxyArgs, '--env', `ARGOCD_BASE_URL=${VIA_PROXY}`, '--', 'argocd-mcp', 'stdio'] } },
      { ARGOCD_API_TOKEN: session.token, http_proxy: corp.url },
    );
  const listApps = async (...ssoxyArgs) => {
    const mcp = await argocdMcp(...ssoxyArgs);
    try {
      return await mcp.call('list_applications');
    } finally {
      await mcp.close();
    }
  };
  const out = {};
  try {
    const mcp = await argocdMcp(...PROXY_ENV, '--env', 'NODE_USE_ENV_PROXY=1');
    try {
      out.user = (await useArgocdTools(mcp)).user;
      check(out.user === 'admin', `the sync names ${out.user}, not admin, whose token argocd-mcp sent`);
    } finally {
      await mcp.close();
    }
    check(!corp.seen.length, `the inherited http_proxy got ${JSON.stringify(corp.seen)}`);

    // Node prefers the lowercase http_proxy, which ssoxy sets to HTTP_PROXY's {proxy} too: with
    // NO_PROXY left as it is as well, the inherited http_proxy still gets nothing.
    const alone = await listApps('--env', 'HTTP_PROXY={proxy}', '--env', 'NODE_USE_ENV_PROXY=1');
    out.httpProxyAlone = `${alone.ok ? 'listed' : alone.text.slice(0, 200)}; the inherited http_proxy got ${corp.seen.length} request(s)`;
    log(`  HTTP_PROXY alone: ${out.httpProxyAlone}`);
    check(alone.ok && alone.text.includes(`"name":"${ARGOCD_APP}"`) && !corp.seen.length, `HTTP_PROXY alone: ${out.httpProxyAlone}`);

    // Without NODE_USE_ENV_PROXY, Node's fetch skips the proxy and looks ssoxy.invalid up, which
    // argocd-mcp reports as `fetch failed`; Node itself names the cause.
    const direct = await listApps(...PROXY_ENV);
    const node = await ssoxyRun(site, PROXY_ENV, ['node', '-e', `fetch('${VIA_PROXY}/').catch((e) => console.log(e.cause?.code))`]);
    out.skipsProxy = `argocd-mcp: ${direct.text.slice(0, 200)}; Node's fetch: ${node.stdout.trim()}`;
    log(`  without NODE_USE_ENV_PROXY: ${out.skipsProxy}`);
    check(!direct.ok && direct.text.includes('fetch failed') && node.stdout.trim() === 'ENOTFOUND' && !corp.seen.length, `skipping the proxy: ${out.skipsProxy}`);
  } finally {
    corp.close();
  }
  // curl 8.3 and later read a variable from the environment and put it in a header with --expand-header.
  const argocdHeader = 'Authorization: Bearer {{ARGOCD_TOKEN}}';
  const curl = (ssoxyArgs, url, ...args) =>
    ssoxyRun(
      site,
      ssoxyArgs,
      ['curl', '--silent', '--show-error', '--fail-with-body', '--variable', '%ARGOCD_TOKEN', '--expand-header', argocdHeader,
        ...args, `${url}/api/v1/session/userinfo`],
      { ARGOCD_TOKEN: session.token },
    );
  const userinfo = await curl(['--env', 'SSOXY_TOKEN={token}'], '{url}', '--variable', '%SSOXY_TOKEN', '--expand-header', 'Proxy-Authorization: Bearer {{SSOXY_TOKEN}}');
  check(userinfo.code === 0 && json(userinfo.stdout)?.username === 'admin', `curl userinfo: ${outcome(userinfo)}`);
  log(`  curl's userinfo, with ssoxy's token in Proxy-Authorization: ${userinfo.stdout.trim()}`);
  const refused = await curl(UNREAD_TOKEN, '{url}');
  out.refused = outcome(refused);
  log(`  without ssoxy's token: ${out.refused}`);
  check(refused.code !== 0 && refused.stdout.includes('missing or wrong token'), `curl without ssoxy's token: ${out.refused}`);
  // curl reads only http_proxy for an http:// URL.
  const viaProxy = await curl(PROXY_ENV, VIA_PROXY);
  check(viaProxy.code === 0 && json(viaProxy.stdout)?.username === 'admin', `curl through {proxy}: ${outcome(viaProxy)}`);
  log(`  curl's userinfo through {proxy}: ${viaProxy.stdout.trim()}`);
  // A token Argo CD refuses: its 401 reaches curl as sent, JSON body and all, since it may be about
  // the token and not the session. (userinfo answers anyone, with `{}`; the applications don't.)
  const wrong = await ssoxyRun(
    site,
    PROXY_ENV,
    ['curl', '--silent', '--show-error', '--fail-with-body', '--variable', '%ARGOCD_TOKEN', '--expand-header', argocdHeader,
      '--write-out', '\n%{http_code} %{content_type}', `${VIA_PROXY}/api/v1/applications`],
    { ARGOCD_TOKEN: 'not-an-argocd-token' },
  );
  const [body, status] = wrong.stdout.trim().split('\n');
  out.wrongToken = `${status}: ${body}`;
  log(`  a token Argo CD refuses: ${out.wrongToken}`);
  check(wrong.code === 22 && status?.startsWith('401 application/json') && json(body)?.code === 16, `a token Argo CD refuses: ${outcome(wrong)}`);
  // curl's exit 6 is "Couldn't resolve host": nothing left the machine.
  const bypass = await curl(PROXY_ENV, VIA_PROXY, '--noproxy', '*');
  out.curlSkipsProxy = outcome(bypass);
  log(`  curl --noproxy '*': ${out.curlSkipsProxy}`);
  check(bypass.code === 6, `curl skipping the proxy: ${out.curlSkipsProxy}`);
  return out;
}

/** An HTTP proxy on loopback that records the requests it gets and answers each with a 502. */
async function loggingProxy() {
  const seen = [];
  const server = createServer((req, res) => {
    const { authorization, 'proxy-authorization': proxyAuthorization } = req.headers;
    seen.push({ method: req.method, url: req.url, authorization, proxyAuthorization });
    res.writeHead(502).end('logging proxy: no upstream');
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  return { url: `http://127.0.0.1:${server.address().port}`, seen, close: () => server.close() };
}

// Each scenario belongs to one lab: the Grafanas' (compose.yaml), Argo CD's (compose.argocd.yaml) or
// Vault's (compose.vault.yaml).
const SCENARIOS = {
  iap: { app: GRAFANA, run: () => toolsAndExpiry(SITES.iap) },
  sso: { app: GRAFANA, run: () => toolsAndExpiry(SITES.sso) },
  'session-cookies': { app: GRAFANA, run: () => sessionCookies(SITES.iap) },
  // Slow: each waits out Grafana's 2-minute rotation interval at least twice.
  'sso-rotation-browser-closed': { app: GRAFANA, slow: true, run: () => rotationBrowserClosed(SITES.sso) },
  'sso-rotation-browser-open': { app: GRAFANA, slow: true, run: () => rotationBrowserOpen(SITES.sso) },
  'sso-own-token': { app: GRAFANA, run: () => grafanaOwnToken(SITES.sso) },
  argocd: { app: ARGOCD, run: () => toolsAndExpiry(SITES.argocd) },
  // argocd-sso and argocd-session-cookies run only when named: argocd-split-token covers the Dex login,
  // and session-cookies a session-only cookie like argocd.token.
  'argocd-sso': { app: ARGOCD, slow: true, run: () => tools(SITES['argocd-sso']) },
  'argocd-iap': { app: ARGOCD, run: () => tools(SITES['argocd-iap']) },
  'argocd-iap-own-token': { app: ARGOCD, run: () => argocdOwnToken(SITES['argocd-iap-own-token']) },
  'argocd-split-token': {
    app: ARGOCD,
    run: async () => {
      const out = await tools(SITES['argocd-sso'], LONG_USER);
      check(out.cookie.includes('split into'), `argocd.token is not split: ${out.cookie}`);
      return out;
    },
  },
  'argocd-session-cookies': { app: ARGOCD, slow: true, run: () => sessionCookies(SITES.argocd) },
  // Slow, and need ARGOCD_SESSION_DURATION=6m.
  'argocd-renewal': { app: ARGOCD, slow: true, run: () => renewal(SITES.argocd) },
  'argocd-logout-after-renewal': { app: ARGOCD, slow: true, run: () => logoutAfterRenewal(SITES.argocd) },
  vault: { app: VAULT, run: () => toolsAndExpiry(SITES.vault) },
  'vault-mcp': { app: VAULT, run: () => toolsAndExpiry(SITES['vault-mcp']) },
  'vault-cli': { app: VAULT, run: () => vaultCli(SITES.vault) },
  // Runs only when named: it records, and checks nothing.
  'vault-no-authorization': { app: VAULT, slow: true, run: () => vaultNoAuthorization(SITES.vault) },
};

/** Waits until `url` answers with a status `ok` accepts, for up to 3 minutes. */
async function ready(url, ok, headers = {}) {
  for (let i = 0; i < 180; i++) {
    const status = await fetch(url, { headers: { 'X-Requested-With': 'XMLHttpRequest', ...headers } }).then(
      (r) => r.status,
      () => 0,
    );
    if (ok(status)) return;
    await sleep(1000);
  }
  throw new Error(`${url} never came up`);
}

async function waitForArgocd() {
  await ready('https://dex.lab.test/dex/.well-known/openid-configuration', (s) => s === 200);
  await ready('https://argocd.lab.test/api/version', (s) => s === 200);
}

async function waitForVault() {
  await ready('https://dex.lab.test/dex/.well-known/openid-configuration', (s) => s === 200);
  // The IAP stand-in answers for both sites; vault-init creates the agent token last.
  await ready('https://vault.lab.test/v1/sys/health', (s) => s === 401);
  await ready('https://vault-mcp.lab.test/health', (s) => s === 401);
  await ready('http://vault:8200/v1/auth/token/lookup-self', (s) => s === 200, { 'X-Vault-Token': VAULT_TOKEN });
}

async function waitForGrafanas() {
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
  const lab = { grafana: GRAFANA, argocd: ARGOCD, vault: VAULT }[process.env.SSOXY_LAB ?? 'grafana'];
  check(lab, `no lab named ${process.env.SSOXY_LAB}`);
  const own = Object.keys(SCENARIOS).filter((n) => SCENARIOS[n].app === lab);
  const wanted = process.argv.slice(2);
  const names = wanted.length ? wanted : own.filter((n) => !SCENARIOS[n].slow);
  for (const name of names) check(own.includes(name), `this lab has no scenario named ${name}; it has: ${own.join(', ')}`);
  log('waiting for the lab');
  await lab.ready();
  // As a user does once per site; without it ssoxy won't use the browser's session there.
  for (const site of Object.values(SITES)) {
    const r = await run('ssoxy', ['allow', 'add', site.url]);
    check(r.code === 0, `ssoxy allow add ${site.url}: ${r.stderr.trim()}`);
  }
  log(`the lab is up; running ${names.join(', ')}`);
  let timedOut = false;
  for (const name of names) {
    log(`${name}: start`);
    const t = Date.now();
    // A hang fails the scenario, so the run still ends and the xtask saves the lab's logs.
    const minutes = SCENARIOS[name].slow ? 15 : 5;
    const done = new AbortController();
    const timeout = sleep(minutes * 60_000, undefined, { signal: done.signal }).then(
      () => {
        timedOut = true;
        throw new Failed(`still running after ${minutes} minutes`);
      },
      () => {}, // the scenario ended first
    );
    try {
      // Each scenario starts from a logged-out browser with "Continue where you left off", unless it
      // sets the browser up itself. Inside the try, so a browser the last scenario broke fails only this one.
      await freshBrowser({ restoreSession: true });
      const detail = await Promise.race([SCENARIOS[name].run(), timeout]);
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
