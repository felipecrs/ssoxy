// A minimal MCP client over stdio, with no dependencies: newline-delimited JSON-RPC, as the
// protocol's stdio transport defines it. It measures what an agent's context would receive.
import { spawn, spawnSync } from 'node:child_process';

/** Tokens, estimated as UTF-8 bytes / 4. This is a rough rule, not any model's tokenizer. */
export const estimateTokens = (bytes) => Math.ceil(bytes / 4);

/** Image size from a base64 PNG or JPEG, so a screenshot can be priced. */
function imageSize(base64) {
  const b = Buffer.from(base64, 'base64');
  if (b.length > 24 && b.readUInt32BE(0) === 0x89504e47) {
    return { w: b.readUInt32BE(16), h: b.readUInt32BE(20) };
  }
  if (b[0] === 0xff && b[1] === 0xd8) {
    for (let i = 2; i + 9 < b.length; ) {
      if (b[i] !== 0xff) { i++; continue; }
      const m = b[i + 1];
      const len = b.readUInt16BE(i + 2);
      if (m >= 0xc0 && m <= 0xcf && m !== 0xc4 && m !== 0xc8 && m !== 0xcc) {
        return { h: b.readUInt16BE(i + 5), w: b.readUInt16BE(i + 7) };
      }
      i += 2 + len;
    }
  }
  return null;
}

/**
 * What a host puts in the model's context for a tool result: the text blocks, and for each image
 * the tokens Anthropic documents for it (width x height / 750, at most 1,600 for one image).
 * `structuredContent` is not counted, because hosts send `content`.
 */
export function contextCost(result) {
  let textBytes = 0;
  let imageTokens = 0;
  let images = 0;
  for (const block of result?.content ?? []) {
    if (block.type === 'text') textBytes += Buffer.byteLength(block.text ?? '', 'utf8');
    else if (block.type === 'image') {
      images++;
      const s = imageSize(block.data ?? '');
      imageTokens += s ? Math.min(1600, Math.ceil((s.w * s.h) / 750)) : 1600;
    }
  }
  return { textBytes, images, tokens: estimateTokens(textBytes) + imageTokens, imageTokens };
}

export function killTree(proc) {
  if (!proc || proc.exitCode !== null) return;
  if (process.platform === 'win32') {
    spawnSync('taskkill', ['/PID', String(proc.pid), '/T', '/F'], { stdio: 'ignore' });
  } else {
    try { process.kill(-proc.pid, 'SIGKILL'); } catch { proc.kill('SIGKILL'); }
  }
}

export class McpClient {
  constructor(proc) {
    this.proc = proc;
    this.next = 1;
    this.pending = new Map();
    this.buffer = '';
    this.stderr = '';
    proc.stdout.setEncoding('utf8');
    proc.stdout.on('data', (d) => this.#onData(d));
    proc.stderr.setEncoding('utf8');
    proc.stderr.on('data', (d) => { this.stderr = (this.stderr + d).slice(-4000); });
    proc.on('exit', () => {
      for (const { reject } of this.pending.values()) reject(new Error(`server exited: ${this.stderr}`));
      this.pending.clear();
    });
  }

  /** Start `cmd args` and complete the MCP handshake. */
  static async start(cmd, args, { env = {}, cwd, timeoutMs = 180_000 } = {}) {
    const proc = spawn(cmd, args, {
      cwd,
      env: { ...process.env, ...env },
      stdio: ['pipe', 'pipe', 'pipe'],
      detached: process.platform !== 'win32',
      windowsHide: true,
    });
    const client = new McpClient(proc);
    const t0 = performance.now();
    const init = await client.request('initialize', {
      protocolVersion: '2025-06-18',
      capabilities: {},
      clientInfo: { name: 'ssoxy-benchmarks', version: '1' },
    }, timeoutMs);
    client.notify('notifications/initialized');
    client.startMs = performance.now() - t0;
    client.serverInfo = init.serverInfo;
    return client;
  }

  #onData(chunk) {
    this.buffer += chunk;
    for (let nl; (nl = this.buffer.indexOf('\n')) >= 0; ) {
      const line = this.buffer.slice(0, nl).trim();
      this.buffer = this.buffer.slice(nl + 1);
      if (!line.startsWith('{')) continue;
      let msg;
      try { msg = JSON.parse(line); } catch { continue; }
      if (msg.id !== undefined && (msg.result !== undefined || msg.error !== undefined) && this.pending.has(msg.id)) {
        const p = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        clearTimeout(p.timer);
        msg.error ? p.reject(Object.assign(new Error(msg.error.message), { rpc: msg.error })) : p.resolve(msg.result);
      } else if (msg.id !== undefined && msg.method) {
        // A request from the server (ping, roots/list, ...): answer, so it never waits on us.
        const result = msg.method === 'ping' ? {} : undefined;
        const reply = result ? { jsonrpc: '2.0', id: msg.id, result } : { jsonrpc: '2.0', id: msg.id, error: { code: -32601, message: 'not supported' } };
        this.proc.stdin.write(JSON.stringify(reply) + '\n');
      }
    }
  }

  request(method, params, timeoutMs = 120_000) {
    const id = this.next++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`${method} timed out after ${timeoutMs} ms`));
      }, timeoutMs);
      this.pending.set(id, { resolve, reject, timer });
      this.proc.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
    });
  }

  notify(method, params) {
    this.proc.stdin.write(JSON.stringify({ jsonrpc: '2.0', method, params }) + '\n');
  }

  /** The tool list, with what a host would put in the context for it. */
  async listTools() {
    const tools = [];
    let cursor;
    do {
      const r = await this.request('tools/list', cursor ? { cursor } : {});
      tools.push(...r.tools);
      cursor = r.nextCursor;
    } while (cursor);
    const bytes = Buffer.byteLength(JSON.stringify(tools), 'utf8');
    return { tools, count: tools.length, bytes, tokens: estimateTokens(bytes) };
  }

  /** Call a tool; never throws for a tool error, so a failed run is a result too. */
  async callTool(name, args = {}, timeoutMs = 120_000) {
    const t0 = performance.now();
    try {
      const result = await this.request('tools/call', { name, arguments: args }, timeoutMs);
      return { ok: !result.isError, ms: performance.now() - t0, result, ...contextCost(result) };
    } catch (e) {
      const text = String(e.message);
      return { ok: false, ms: performance.now() - t0, result: { content: [{ type: 'text', text }] }, ...contextCost({ content: [{ type: 'text', text }] }), error: text };
    }
  }

  close() { killTree(this.proc); }
}

/** The text of a tool result, for a script that needs to read it. */
export const textOf = (r) => (r?.result?.content ?? []).filter((b) => b.type === 'text').map((b) => b.text).join('\n');
