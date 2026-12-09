// How each path under test is started. Every server runs headless, on a throwaway profile, and
// none of them touches your own browser, your ssoxy config or the ssoxy extension.
import { mkdtempSync, writeFileSync, mkdirSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { McpClient } from './mcp.mjs';

/** The benchmarks folder: its mise.toml pins the versions, so every command runs from here. */
export const BENCH_DIR = join(dirname(fileURLToPath(import.meta.url)), '..');

/** A new scratch folder for one run, with ssoxy's config, state and endpoint inside it. */
export function scratch(label) {
  const dir = mkdtempSync(join(tmpdir(), `ssoxy-bench-${label}-`));
  mkdirSync(join(dir, 'home'));
  writeFileSync(join(dir, 'config.jsonc'), JSON.stringify({ method: 'cookies', browser: 'chrome' }));
  return dir;
}

/**
 * ssoxy's environment for a benchmark: nothing opens on the desktop, and nothing reaches your
 * config, your folders or the extension (the endpoint names a pipe or socket nobody listens on).
 */
export function ssoxyEnv(dir) {
  return {
    SSOXY_NO_OPEN: '1',
    SSOXY_ASK: 'never',
    SSOXY_NOTIFY: 'never',
    SSOXY_CONFIG: join(dir, 'config.jsonc'),
    SSOXY_HOME: join(dir, 'home'),
    SSOXY_STATE_DIR: join(dir, 'home', 'state'),
    SSOXY_ENDPOINT: process.platform === 'win32' ? '\\.\pipe\ssoxy-bench-none' : join(dir, 'none.sock'),
  };
}

const mise = (tool, bin, args) => ['x', tool, '--', bin, ...args];
const start = (cmd, args, opts) => McpClient.start(cmd, args, { cwd: BENCH_DIR, ...opts });

/** `ssoxy web mcp`: web tools that load pages in ssoxy's own headless browser. */
export const startSsoxyWeb = (dir) => start('ssoxy', ['web', 'mcp'], { env: ssoxyEnv(dir) });

export const startPlaywright = (dir) =>
  start('mise', mise('npm:@playwright/mcp', 'playwright-mcp', ['--headless', '--isolated', '--browser', 'chrome', '--output-dir', join(dir, 'playwright')]));

export const startDevtools = () =>
  start('mise', mise('npm:chrome-devtools-mcp', 'chrome-devtools-mcp', ['--headless', '--isolated', '--no-usage-statistics', '--no-performance-crux']));

/**
 * An MCP server for an app, run behind `ssoxy run`. The app is a public demo that needs no sign-in,
 * so the request carries one made-up cookie; the point is that the server's own answers reach the
 * agent through ssoxy, whose proxy adds nothing to them.
 */
function behindSsoxy(dir, site, env, tool, bin, args, serverEnv = {}) {
  const envArgs = Object.entries(env).flatMap(([k, v]) => ['--env', `${k}=${v}`]);
  return start('ssoxy', [
    'run', site, '--method', 'cookies', '--browser', 'chrome', '--seed-cookie', 'ssoxy-bench=1', '--no-open', '--mcp',
    ...envArgs, '--', 'mise', ...mise(tool, bin, args),
  ], { env: { ...ssoxyEnv(dir), ...serverEnv } });
}

export const startGrafana = (dir, extra = []) =>
  behindSsoxy(dir, 'https://play.grafana.org', { GRAFANA_URL: '{url}', GRAFANA_SERVICE_ACCOUNT_TOKEN: '{token}' }, 'github:grafana/mcp-grafana', 'mcp-grafana', extra);

export const startArgocd = (dir) =>
  behindSsoxy(dir, 'https://cd.apps.argoproj.io', { ARGOCD_API_TOKEN: '{token}', ARGOCD_BASE_URL: '{url}' }, 'npm:argocd-mcp', 'argocd-mcp', ['stdio'], { MCP_READ_ONLY: 'true' });
