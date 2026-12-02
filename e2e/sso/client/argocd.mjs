// Argo CD scenarios for the SSO lab (compose.argocd.yaml): log in to Argo CD's web UI in Chromium
// three ways, then run the Argo CD MCP server (argocd-mcp) through ssoxy-cookies. lab.mjs passes its
// browser and helpers in as `lab`.
import { setTimeout as sleep } from 'node:timers/promises';
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { StdioClientTransport } from '@modelcontextprotocol/sdk/client/stdio.js';

const ADMIN = { login: 'admin', password: 'password' }; // argocd/init.sh
const DEX_USER = { login: 'lab@lab.test', password: 'password' }; // dex/config.yaml
// Its ID token is over 4 KB, so Argo CD splits it into argocd.token and argocd.token-1.
const LONG_USER = { login: 'long@lab.test', password: 'password' };
const APP = 'guestbook';

export const ARGOCD_SITES = {
  // Argo CD's own login: the session is argocd.token, set by Argo CD with no expiry.
  direct: { url: 'https://argocd.lab.test', session: 'argocd.token' },
  // The same Argo CD behind the IAP stand-in: the IAP cookie, then Argo CD's own.
  iap: { url: 'https://argocd-iap.lab.test', session: 'argocd.token', iap: '__Host-GCP_IAP_AUTH_TOKEN_LAB' },
};

export function argocdScenarios(lab) {
  const { log, check, Failed } = lab;

  /** What the page's own JavaScript would see: is there an Argo CD session? */
  const loggedIn = (page) =>
    page
      .eval(`fetch('/api/v1/session/userinfo').then(r => r.ok ? r.json() : {}).then(j => !!j.loggedIn)`)
      .catch(() => false);

  /** Types into a field the way a user does, so React's form state sees it. */
  async function type(page, selector, text) {
    await page.eval(`document.querySelector(${JSON.stringify(selector)}).focus()`);
    await page.browser.send('Input.insertText', { text }, page.sessionId);
  }

  /**
   * Logs in to Argo CD's UI: through the IAP stand-in's Dex login first if the site has one, then
   * Argo CD's own form (`admin`) or its "Log in via Lab SSO" button (`sso`). Returns whether Dex
   * asked for the password.
   */
  async function login(page, site, how, user = DEX_USER) {
    await page.goto(`${site.url}/login`);
    let dexAsked = false;
    let acted = false;
    for (const deadline = Date.now() + 60_000; Date.now() < deadline; await sleep(250)) {
      const href = await page.href();
      if (href.startsWith('https://dex.lab.test/dex/auth')) {
        const submitted = await page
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
        dexAsked ||= submitted;
        continue;
      }
      if (!href.startsWith(site.url)) continue;
      if (await loggedIn(page)) return dexAsked;
      if (acted || !href.includes('/login')) continue;
      if (how === 'admin') {
        if (!(await page.eval(`!!document.querySelector('input[name=password]')`).catch(() => false))) continue;
        await type(page, 'input[name=username]', ADMIN.login);
        await type(page, 'input[name=password]', ADMIN.password);
        await page.eval(`document.querySelector('button[type=submit]').click()`);
        acted = true;
      } else {
        acted = await page
          .eval(`(() => { const a = document.querySelector('a[href^="auth/login"]'); a?.click(); return !!a; })()`)
          .catch(() => false);
      }
    }
    throw new Failed(`could not log in to ${site.url} (${how}); the page is at ${await page.href()}`);
  }

  /** Starts `ssoxy-cookies run <site> -- argocd-mcp stdio` as an MCP host would. */
  async function argocdMcp(site) {
    const transport = new StdioClientTransport({
      command: 'ssoxy-cookies',
      args: [
        'run',
        site.url,
        '--browser',
        'chromium',
        '--token-env',
        'ARGOCD_API_TOKEN',
        '--env',
        `ARGOCD_BASE_URL=${site.url}`,
        '--',
        'argocd-mcp',
        'stdio',
      ],
      env: { ...process.env },
      stderr: 'pipe',
    });
    let stderr = '';
    transport.stderr.on('data', (d) => {
      stderr += d;
      for (const line of String(d).split('\n')) if (line.startsWith('ssoxy')) log(`  | ${line}`);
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

  /** Read tools, and a sync (a POST), through ssoxy: each must return the lab's real data. */
  async function useTools(mcp) {
    const { tools } = await mcp.client.listTools();
    log(`  ${tools.length} tools listed`);
    check(tools.some((t) => t.name === 'sync_application'), `no sync_application among ${tools.map((t) => t.name)}`);

    const apps = await mcp.call('list_applications');
    check(apps.ok && apps.text.includes(`"name":"${APP}"`), `list_applications: ${apps.text.slice(0, 300)}`);
    const app = await mcp.call('get_application', { applicationName: APP });
    check(app.ok && app.text.includes('argocd-example-apps'), `get_application: ${app.text.slice(0, 300)}`);
    const sync = await mcp.call('sync_application', { applicationName: APP });
    check(sync.ok, `sync_application: ${sync.text.slice(0, 300)}`);
    let tree;
    for (const deadline = Date.now() + 60_000; Date.now() < deadline; await sleep(2000)) {
      tree = await mcp.call('get_application_resource_tree', { applicationName: APP });
      if (tree.ok && tree.text.includes('"kind":"Deployment"')) break;
    }
    check(tree.ok && tree.text.includes('guestbook-ui'), `get_application_resource_tree: ${tree.text.slice(0, 300)}`);
    const synced = JSON.parse((await mcp.call('get_application', { applicationName: APP })).text);
    log(`  list_applications, get_application, sync_application and get_application_resource_tree returned the lab data (sync ${synced.status?.sync?.status}, health ${synced.status?.health?.status})`);
  }

  async function untilWorks(mcp, timeout) {
    const start = Date.now();
    let last;
    while (Date.now() - start < timeout) {
      last = await mcp.call('get_application', { applicationName: APP });
      if (last.ok && last.text.includes('argocd-example-apps')) return (Date.now() - start) / 1000;
      await sleep(2000);
    }
    throw new Failed(`still failing after ${timeout / 1000}s: ${last.text.slice(0, 200)}`);
  }

  async function sessionAttrs(site) {
    const cookies = await lab.browser.cookies(site.url);
    const names = [site.session, site.iap].filter(Boolean);
    return Object.fromEntries(
      names.map((n) => {
        const parts = cookies.filter((c) => c.name === n || c.name.startsWith(`${n}-`));
        return [n, `${lab.describeCookie(parts[0])}${parts.length > 1 ? `, split into ${parts.length} cookies` : ''}`];
      }),
    );
  }

  /** Logs in through the UI, waits for Chromium to write the session to disk, and runs the tools. */
  async function tools(site, how, user) {
    const page = await lab.browser.page();
    const dexAsked = await login(page, site, how, user);
    const attrs = await sessionAttrs(site);
    log(`  logged in (${how}${dexAsked ? ', Dex asked for the password' : ''}); ${JSON.stringify(attrs)}`);
    const onDisk = await lab.waitOnDisk(site);
    if (site.iap) await lab.waitOnDisk({ ...site, session: site.iap });
    log(`  on disk after ${onDisk}s`);
    const mcp = await argocdMcp(site);
    try {
      await useTools(mcp);
    } finally {
      await mcp.close();
    }
    return { cookies: attrs, onDiskSecs: onDisk };
  }

  /** Argo CD's logout revokes the token, so ssoxy's copy dies too; it must recover after a new login. */
  async function expiry(site) {
    const page = await lab.browser.page();
    await login(page, site, 'admin');
    await lab.waitOnDisk(site);
    const mcp = await argocdMcp(site);
    try {
      check((await mcp.call('get_application', { applicationName: APP })).ok, 'the first call failed');
      await page.goto(`${site.url}/auth/logout`);
      await sleep(1000);
      check(!(await loggedIn(page)), 'still logged in after logging out');
      const expired = await mcp.call('get_application', { applicationName: APP });
      log(`  after logging out, the tool answered: ${expired.text.slice(0, 200).replaceAll('\n', ' ')}`);
      check(!expired.ok, 'the call still worked after logging out');
      check(/session for \S+ expired: log in/.test(mcp.stderr()), 'ssoxy did not say to log in');
      check(lab.alive(mcp.pid), 'ssoxy stopped');
      const relogin = Date.now();
      await login(page, site, 'admin');
      const secs = await untilWorks(mcp, 120_000);
      const after = Number(((Date.now() - relogin) / 1000).toFixed(1));
      log(`  the tool works again ${after}s after logging in, with the same ssoxy (pid ${mcp.pid})`);
      return { recoveredAfterLoginSecs: after, retrySecs: secs };
    } finally {
      await mcp.close();
    }
  }

  /**
   * Whether ssoxy-cookies can read Argo CD's session-only argocd.token, with and without "Continue
   * where you left off", while the browser runs, after it quits, and after it starts again.
   */
  async function sessionCookies(site) {
    const out = {};
    for (const restoreSession of [false, true]) {
      const key = restoreSession ? 'continueWhereYouLeftOff' : 'defaultStartup';
      await lab.freshBrowser({ restoreSession });
      await login(await lab.browser.page(), site, 'admin');
      const attrs = await sessionAttrs(site);
      const running = await lab.waitOnDisk(site).then(
        (s) => `on disk after ${s}s`,
        (e) => `not on disk: ${e.message}`,
      );
      await lab.browser.close();
      const closed = await lab.onDisk(site);
      lab.browser = await lab.Browser.start();
      await sleep(3000);
      const restarted = await lab.onDisk(site);
      const page = await lab.browser.page();
      await page.goto(`${site.url}/applications`);
      await sleep(2000);
      out[key] = {
        cookie: attrs[site.session],
        whileRunning: running,
        afterQuit: closed.names?.includes(site.session) ? 'on disk' : 'gone',
        afterRestart: restarted.names?.includes(site.session) ? 'on disk' : 'gone',
        restartedBrowserLoggedIn: await loggedIn(page),
      };
      log(`  ${key}: ${JSON.stringify(out[key])}`);
    }
    return out;
  }

  /**
   * Argo CD renews a local user's token on any API call in its last 5 minutes, with a Set-Cookie.
   * Needs ARGOCD_SESSION_DURATION=6m: the browser stays closed, so only ssoxy keeps the session alive,
   * well past the expiry of the token the browser wrote.
   */
  async function renewal(site, minutes = 8) {
    const page = await lab.browser.page();
    await login(page, site, 'admin');
    // With the default 24h session nothing would expire during the run, and the scenario would prove nothing.
    const token = (await lab.browser.cookies(site.url)).find((c) => c.name === site.session).value;
    const { iat, exp } = JSON.parse(Buffer.from(token.split('.')[1], 'base64url'));
    log(`  the browser's token lasts ${exp - iat}s`);
    check(exp - iat < minutes * 60 - 60, 'the session outlasts the run: start the lab with ARGOCD_SESSION_DURATION=6m');
    await lab.waitOnDisk(site);
    await lab.browser.close();
    lab.browser = undefined;
    const mcp = await argocdMcp(site);
    const out = { calls: 0, failures: [] };
    try {
      for (const end = Date.now() + minutes * 60_000; Date.now() < end; await sleep(30_000)) {
        const r = await mcp.call('get_application', { applicationName: APP });
        out.calls++;
        if (!r.ok) out.failures.push(`${lab.stamp()} ${r.text.slice(0, 120)}`);
      }
    } finally {
      await mcp.close();
    }
    log(`  ${out.calls} calls over ${minutes} minutes, ${out.failures.length} failures${out.failures.length ? `: ${out.failures.join(' | ')}` : ''}`);
    check(out.failures.length === 0, 'ssoxy lost the session');
    return out;
  }

  return {
    scenarios: {
      'argocd-admin-tools': () => tools(ARGOCD_SITES.direct, 'admin'),
      'argocd-sso-tools': () => tools(ARGOCD_SITES.direct, 'sso'),
      'argocd-iap-tools': () => tools(ARGOCD_SITES.iap, 'admin'),
      'argocd-split-token': async () => {
        const out = await tools(ARGOCD_SITES.direct, 'sso', LONG_USER);
        check(out.cookies['argocd.token'].includes('split into'), `not split: ${out.cookies['argocd.token']}`);
        return out;
      },
      'argocd-expiry': () => expiry(ARGOCD_SITES.direct),
      'argocd-session-cookies': () => sessionCookies(ARGOCD_SITES.direct),
      // Slow, and needs ARGOCD_SESSION_DURATION=6m.
      'argocd-renewal': () => renewal(ARGOCD_SITES.direct),
    },
    slow: ['argocd-renewal'],
    /** Ready once argocd-server answers through Caddy. */
    async ready(fetchStatus) {
      for (let i = 0; i < 120; i++) {
        if ((await fetchStatus('https://argocd.lab.test/api/version')) === 200) return;
        await sleep(1000);
      }
      throw new Error('Argo CD never came up');
    },
  };
}
