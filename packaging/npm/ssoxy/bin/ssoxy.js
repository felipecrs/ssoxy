#!/usr/bin/env node
'use strict';
// Runs the ssoxy program that the platform package for this OS and CPU carries. npm installs only
// the package whose `os`, `cpu` and `libc` fields match, as an optional dependency of this one.
const { spawn } = require('node:child_process');
const { chmodSync } = require('node:fs');

const platform = `${process.platform}-${process.arch}`;
const exe = process.platform === 'win32' ? 'ssoxy.exe' : 'ssoxy';

function fail(message) {
  console.error(`ssoxy: ${message}`);
  console.error('Other ways to install it: https://ssoxy.felipecrs.com/getting-started/install/');
  process.exit(1);
}

let binary;
try {
  binary = require.resolve(`@ssoxy/${platform}/bin/${exe}`);
} catch {
  fail(
    `no build of ssoxy came with this install for ${platform}. ` +
      'It supports Linux with glibc, macOS and Windows, on x64 and arm64, and npm leaves out the ' +
      'platform package when it runs with --no-optional or --omit=optional.',
  );
}

// npm may pack a file without its executable bit.
if (process.platform !== 'win32') {
  try {
    chmodSync(binary, 0o755);
  } catch {
    // A read-only install keeps whatever mode it has.
  }
}

const child = spawn(binary, process.argv.slice(2), { stdio: 'inherit' });
// An MCP host stops a server by signalling the process it started, which is this one.
for (const signal of ['SIGTERM', 'SIGHUP']) {
  process.on(signal, () => child.kill(signal));
}
// A terminal's Ctrl-C reaches the program on its own, and its handling of it is its own: stay
// alive until it ends instead of passing the signal on a second time (on Windows, kill is a hard stop).
// shortcut: a SIGINT sent to this process alone is lost, forward it when stdin is not a terminal if
// a host ever stops a server that way.
process.on('SIGINT', () => {});
child.on('error', (error) => fail(`could not start ${binary}: ${error.message}`));
child.on('exit', (code, signal) => {
  if (signal) {
    process.removeAllListeners(signal);
    process.kill(process.pid, signal);
  } else {
    process.exit(code ?? 1);
  }
});
