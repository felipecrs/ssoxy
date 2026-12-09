// A fake internal app behind a sign-in, for the session-expiry scenario: a JSON API that answers
// 401 without a session (as Grafana and Argo CD do), and pages that redirect to a sign-in page
// (as most single sign-on apps do). `expire()` ends every session, as a timeout does.
import { createServer } from 'node:http';

const ITEMS = Array.from({ length: 25 }, (_, i) => ({ id: i + 1, name: `service-${String(i + 1).padStart(2, '0')}`, status: i % 7 === 0 ? 'Degraded' : 'Healthy' }));

export async function startLab() {
  let valid = true;
  const signedIn = (req) => valid && /(?:^|;\s*)lab_session=valid(?:;|$)/.test(req.headers.cookie ?? '');
  const server = createServer((req, res) => {
    const send = (code, type, body, headers = {}) => { res.writeHead(code, { 'content-type': type, ...headers }); res.end(body); };
    const path = new URL(req.url, 'http://x').pathname;
    if (path === '/api/items') {
      return signedIn(req) ? send(200, 'application/json', JSON.stringify({ items: ITEMS })) : send(401, 'application/json', JSON.stringify({ message: 'Unauthorized' }));
    }
    if (path === '/items') {
      if (!signedIn(req)) return send(302, 'text/plain', '', { location: '/login' });
      const rows = ITEMS.map((i) => `<tr><td>${i.id}</td><td>${i.name}</td><td>${i.status}</td></tr>`).join('');
      return send(200, 'text/html', `<!doctype html><title>Items</title><h1>Items</h1><table><tr><th>ID</th><th>Name</th><th>Status</th></tr>${rows}</table>`);
    }
    if (path === '/login') {
      return send(200, 'text/html', '<!doctype html><title>Sign in</title><h1>Sign in to Lab</h1><form method="post"><label>Email <input name="email"></label><label>Password <input name="password" type="password"></label><button>Sign in</button></form>');
    }
    send(404, 'text/plain', 'not found');
  });
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  return {
    origin: `http://127.0.0.1:${server.address().port}`,
    items: ITEMS,
    expire: () => { valid = false; },
    close: () => server.close(),
  };
}
