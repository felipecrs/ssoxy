// Signs in to the demo's Grafana in a headless Chromium, the way a person does in their own
// browser, and quits it so it writes its cookie store: the session ssoxy's cookies method reads.
// Usage: node login.mjs <Grafana's URL> [<Chromium's profile directory>]
import { spawn } from 'node:child_process';
import { setTimeout as sleep } from 'node:timers/promises';

const site = process.argv[2] ?? 'http://localhost:3000';
const profile = process.argv[3] ?? `${process.env.HOME}/.config/chromium`;
const USER = { login: 'lab@lab.test', password: 'password' };

const chromium = spawn(
  'chromium',
  ['--headless', '--no-sandbox', '--password-store=basic', `--user-data-dir=${profile}`,
   '--remote-debugging-port=9222', '--no-first-run', '--no-default-browser-check', 'about:blank'],
  { stdio: ['ignore', 'ignore', 'pipe'] },
);
let stderr = '';
chromium.stderr.on('data', (d) => (stderr += d));
const exited = new Promise((resolve) => chromium.on('exit', resolve));

let url;
for (const deadline = Date.now() + 30_000; Date.now() < deadline; await sleep(100)) {
  try {
    url = (await (await fetch('http://127.0.0.1:9222/json/version')).json()).webSocketDebuggerUrl;
    break;
  } catch {}
}
if (!url) throw new Error(`Chromium did not start:\n${stderr}`);

const ws = new WebSocket(url);
await new Promise((resolve, reject) => ((ws.onopen = resolve), (ws.onerror = reject)));
const pending = new Map();
let next = 1;
ws.onmessage = ({ data }) => {
  const msg = JSON.parse(data);
  const call = pending.get(msg.id);
  if (call) (pending.delete(msg.id), msg.error ? call.reject(new Error(msg.error.message)) : call.resolve(msg.result));
};
const send = (method, params = {}, sessionId) =>
  new Promise((resolve, reject) => {
    const id = next++;
    pending.set(id, { resolve, reject });
    ws.send(JSON.stringify({ id, method, params, sessionId }));
  });

const { targetId } = await send('Target.createTarget', { url: 'about:blank' });
const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
const evaluate = async (expression) =>
  (await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true }, sessionId)).result.value;

await send('Page.navigate', { url: `${site}/` }, sessionId);
let submitted = false;
for (const deadline = Date.now() + 60_000; ; await sleep(250)) {
  if (Date.now() > deadline) throw new Error(`could not sign in; the page is at ${await evaluate('location.href').catch(() => '')}`);
  const href = await evaluate('location.href').catch(() => '');
  if (href.startsWith(site) && (await evaluate(`fetch('/api/user').then(r => r.status)`).catch(() => 0)) === 200) break;
  if (!submitted && href.includes('/dex/auth')) {
    // Dex's form: fill it in and submit it once the page has loaded.
    submitted = await evaluate(`(() => {
      const login = document.querySelector('#login');
      if (!login) return false;
      login.value = ${JSON.stringify(USER.login)};
      document.querySelector('#password').value = ${JSON.stringify(USER.password)};
      login.form.submit();
      return true;
    })()`).catch(() => false);
  }
}

// Quits the way a user does, so Chromium writes its cookie store (it would write it about 30 seconds
// after the last change otherwise).
await send('Browser.close').catch(() => {});
if (!(await Promise.race([exited.then(() => true), sleep(30_000, false)]))) chromium.kill('SIGKILL');
console.log(`signed in to ${site} as ${USER.login}`);
process.exit(0);
