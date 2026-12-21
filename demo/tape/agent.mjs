// A stand-in for an AI agent, for the demo tape: it reads an MCP host config, starts the server it
// names, makes the calls it is given and prints what comes back. No model, so a recording is the
// same every time. Like a real host, it keeps the one server running between calls.
//
//   agent <server> <step>...
//
// A step is `tool` or `tool=<arguments as JSON>`, or `wait=<seconds>`. The config is ./mcp.json, or
// the file AGENT_CONFIG names, in the format MCP hosts use.
import { readFile } from 'node:fs/promises';
import { setTimeout as sleep } from 'node:timers/promises';
import { Client } from '@modelcontextprotocol/client';
import { StdioClientTransport } from '@modelcontextprotocol/client/stdio';

const [name, ...steps] = process.argv.slice(2);
if (!name || steps.length === 0) {
  console.error('usage: agent <server> <tool[=json] | wait=seconds>...');
  process.exit(2);
}
// A result line longer than the terminal is cut, as a host's log view would, so a recording stays
// readable. An error is shown whole.
const width = process.stdout.columns ?? 120;
const clip = (text) =>
  text
    .split('\n')
    .map((line) => (line.length > width - 1 ? `${line.slice(0, width - 2)}…` : line))
    .join('\n');
const config = JSON.parse(await readFile(process.env.AGENT_CONFIG ?? 'mcp.json', 'utf8'));
const server = config.mcpServers?.[name];
if (!server) {
  console.error(`agent: no server named ${name} in the config`);
  process.exit(2);
}

const transport = new StdioClientTransport({
  command: server.command,
  args: server.args ?? [],
  env: { ...process.env, ...server.env },
  stderr: 'pipe',
});
// A host logs its server's stderr; here only what ssoxy says, so the screen stays readable.
transport.stderr.on('data', (d) => {
  for (const line of String(d).split('\n')) if (line.startsWith('ssoxy')) console.log(`  ${line}`);
});
const client = new Client({ name: 'agent', version: '1.0.0' });
let code = 0;
try {
  await client.connect(transport);
  for (const step of steps) {
    const [tool, ...rest] = step.split('=');
    if (tool === 'wait') {
      await sleep(Number(rest[0]) * 1000);
      continue;
    }
    const args = rest.length ? rest.join('=') : '{}';
    console.log(`> ${name}.${tool} ${args}`);
    try {
      const result = await client.callTool({ name: tool, arguments: JSON.parse(args) });
      const text = (result.content ?? []).map((c) => c.text ?? '').join('\n');
      console.log(result.isError ? `error: ${text}` : clip(text));
      if (result.isError) code = 1;
    } catch (e) {
      console.log(`error: ${e.message}`);
      code = 1;
    }
  }
} catch (e) {
  console.log(`error: ${e.message}`);
  code = 1;
} finally {
  await client.close().catch(() => {});
}
process.exit(code);
