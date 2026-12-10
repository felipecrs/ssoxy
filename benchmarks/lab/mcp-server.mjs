// A small stand-in for an MCP server for an app: one tool that calls the app's API and returns its
// answer, or the error text, as most such servers do. Environment: LAB_URL, LAB_TOKEN (sent as a
// Bearer token), LAB_COOKIE (a copied session cookie, for the run without ssoxy).
import { createInterface } from 'node:readline';

const url = process.env.LAB_URL;
const send = (m) => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...m }) + '\n');

async function listItems() {
  const headers = {};
  if (process.env.LAB_TOKEN) headers.authorization = `Bearer ${process.env.LAB_TOKEN}`;
  if (process.env.LAB_COOKIE) headers.cookie = process.env.LAB_COOKIE;
  const res = await fetch(`${url}/api/items`, { headers, redirect: 'manual' });
  const body = await res.text();
  return res.ok ? { content: [{ type: 'text', text: body }] } : { isError: true, content: [{ type: 'text', text: `Request failed: HTTP ${res.status} ${body}` }] };
}

createInterface({ input: process.stdin }).on('line', async (line) => {
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') send({ id: msg.id, result: { protocolVersion: '2025-06-18', capabilities: { tools: {} }, serverInfo: { name: 'lab', version: '1' } } });
  else if (msg.method === 'tools/list') send({ id: msg.id, result: { tools: [{ name: 'list_items', description: 'List the items.', inputSchema: { type: 'object', properties: {} } }] } });
  else if (msg.method === 'tools/call') send({ id: msg.id, result: await listItems() });
  else if (msg.id !== undefined) send({ id: msg.id, result: {} });
});
