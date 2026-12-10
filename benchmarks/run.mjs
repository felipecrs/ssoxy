#!/usr/bin/env node
// Usage: node run.mjs [web] [apps] [session] [--runs N] [--out DIR]
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { cpus, totalmem, version as osVersion } from 'node:os';
import { fileURLToPath } from 'node:url';

const args = process.argv.slice(2);
const opt = (name, dflt) => { const i = args.indexOf(`--${name}`); return i < 0 ? dflt : args.splice(i, 2)[1]; };
const runs = Number(opt('runs', 5));
const outDir = opt('out', fileURLToPath(new URL('./results/', import.meta.url)));
const sections = args.length ? args : ['web', 'apps', 'session'];
const log = (m) => console.error(`[${new Date().toISOString().slice(11, 19)}] ${m}`);

// The versions mise.toml pins: the ones this run used. A server's own `serverInfo` can say 0.0.0.
const pins = {};
for (const line of readFileSync(new URL('./mise.toml', import.meta.url), 'utf8').split('[tasks')[0].split('\n')) {
  const m = /^"?([^"=\s]+)"?\s*=\s*(?:"([^"]+)"|\{\s*version\s*=\s*"([^"]+)")/.exec(line);
  if (m) pins[m[1]] = m[2] ?? m[3];
}

const fresh = { pins, date: new Date().toISOString().slice(0, 10), runs, platform: `${osVersion()} (${process.platform} ${process.arch})`, cpu: `${cpus()[0].model.trim()}, ${cpus().length} threads`, memoryGiB: Math.round(totalmem() / 2 ** 30), node: process.version };
mkdirSync(outDir, { recursive: true });
const file = join(outDir, `${fresh.date}.json`);
// A run of some sections keeps the others from the same day's file.
const results = existsSync(file) ? { ...JSON.parse(readFileSync(file, 'utf8')), ...fresh } : fresh;
for (const name of sections) {
  const mod = await import(`./tasks/${name}.mjs`);
  results[name] = await mod.run({ runs, log });
}
writeFileSync(file, JSON.stringify(results, null, 2));
log(`wrote ${file}`);
process.exit(0);
