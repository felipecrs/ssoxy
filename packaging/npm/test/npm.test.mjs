// Run with: node --test packaging/npm/test
import assert from 'node:assert/strict';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { after, before, describe, test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { build, PLATFORMS, TAR } from '../build.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const launcher = join(here, '..', 'ssoxy', 'bin', 'ssoxy.js');
const scratch = mkdtempSync(join(tmpdir(), 'ssoxy-npm-test-'));
after(() => rmSync(scratch, { recursive: true, force: true }));

// The CRC-32 of a zip entry. node:zlib has one only from Node 22.2, and CI's images carry older.
function crc32(data) {
  let crc = 0xffffffff;
  for (const byte of data) {
    crc ^= byte;
    for (let bit = 0; bit < 8; bit++) crc = (crc >>> 1) ^ (0xedb88320 & -(crc & 1));
  }
  return (crc ^ 0xffffffff) >>> 0;
}

// A zip with the files stored, which is all the build needs to unpack.
function zip(files) {
  const parts = [];
  const central = [];
  let offset = 0;
  for (const [name, data] of Object.entries(files)) {
    const nameBuf = Buffer.from(name);
    const crc = crc32(data);
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(data.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(nameBuf.length, 26);
    parts.push(local, nameBuf, data);
    const entry = Buffer.alloc(46);
    entry.writeUInt32LE(0x02014b50, 0);
    entry.writeUInt16LE(20, 4);
    entry.writeUInt16LE(20, 6);
    entry.writeUInt32LE(crc, 16);
    entry.writeUInt32LE(data.length, 20);
    entry.writeUInt32LE(data.length, 24);
    entry.writeUInt16LE(nameBuf.length, 28);
    entry.writeUInt32LE(offset, 42);
    central.push(entry, nameBuf);
    offset += 30 + nameBuf.length + data.length;
  }
  const directory = Buffer.concat(central);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(Object.keys(files).length, 8);
  end.writeUInt16LE(Object.keys(files).length, 10);
  end.writeUInt32LE(directory.length, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...parts, directory, end]);
}

// A release's assets: an archive per target holding a program and the font's notice, and SHA256SUMS.
function fakeRelease(dir) {
  mkdirSync(dir, { recursive: true });
  const sums = [];
  for (const { target, os } of PLATFORMS) {
    const windows = os === 'win32';
    const files = { [windows ? 'ssoxy.exe' : 'ssoxy']: Buffer.from(`program for ${target}`), 'Inter-LICENSE.txt': Buffer.from('notice') };
    const name = `ssoxy-${target}.${windows ? 'zip' : 'tar.gz'}`;
    if (windows) {
      writeFileSync(join(dir, name), zip(files));
    } else {
      const staging = join(dir, `staging-${target}`);
      mkdirSync(staging);
      for (const [file, data] of Object.entries(files)) writeFileSync(join(staging, file), data);
      chmodSync(join(staging, 'ssoxy'), 0o755);
      execFileSync(TAR, ['-czf', join(dir, name), '-C', staging, ...Object.keys(files)]);
      rmSync(staging, { recursive: true });
    }
    sums.push(`${createHash('sha256').update(readFileSync(join(dir, name))).digest('hex')}  ${name}`);
  }
  writeFileSync(join(dir, 'SHA256SUMS'), sums.join('\n') + '\n');
}

describe('build', () => {
  const assets = join(scratch, 'assets');
  const out = join(scratch, 'out');
  before(() => {
    fakeRelease(assets);
    build({ version: '1.2.3', assets, out });
  });

  test('every release target gets a platform package that npm installs only where it fits', () => {
    for (const { target, os, cpu, libc } of PLATFORMS) {
      const dir = join(out, `${os}-${cpu}`);
      const manifest = JSON.parse(readFileSync(join(dir, 'package.json'), 'utf8'));
      assert.equal(manifest.name, `@ssoxy/${os}-${cpu}`);
      assert.equal(manifest.version, '1.2.3');
      assert.deepEqual(manifest.os, [os]);
      assert.deepEqual(manifest.cpu, [cpu]);
      assert.deepEqual(manifest.libc, libc && [libc]);
      const exe = join(dir, 'bin', os === 'win32' ? 'ssoxy.exe' : 'ssoxy');
      assert.equal(readFileSync(exe, 'utf8'), `program for ${target}`);
      assert.equal(readFileSync(join(dir, 'Inter-LICENSE.txt'), 'utf8'), 'notice');
      assert.match(readFileSync(join(dir, 'LICENSE'), 'utf8'), /^MIT License/);
      // Windows has no executable bit to keep: the launcher sets it, and the build runs on Linux.
      if (os !== 'win32' && process.platform !== 'win32') assert.ok(statSync(exe).mode & 0o100, `${exe} is executable`);
    }
  });

  test('the ssoxy package pins each platform package to its own version', () => {
    const manifest = JSON.parse(readFileSync(join(out, 'ssoxy', 'package.json'), 'utf8'));
    assert.equal(manifest.version, '1.2.3');
    assert.deepEqual(
      manifest.optionalDependencies,
      Object.fromEntries(PLATFORMS.map(({ os, cpu }) => [`@ssoxy/${os}-${cpu}`, '1.2.3'])),
    );
    assert.equal(manifest.mcpName, 'io.github.felipecrs/ssoxy');
    assert.equal(statSync(join(out, 'ssoxy', manifest.bin.ssoxy)).isFile(), true);
    assert.match(readFileSync(join(out, 'ssoxy', 'LICENSE'), 'utf8'), /^MIT License/);
  });

  test('an archive that does not match SHA256SUMS stops the build', () => {
    const bad = join(scratch, 'bad');
    fakeRelease(bad);
    const archive = join(bad, 'ssoxy-x86_64-unknown-linux-gnu.tar.gz');
    writeFileSync(archive, Buffer.concat([readFileSync(archive), Buffer.from('x')]));
    assert.throws(() => build({ version: '1.2.3', assets: bad, out: join(scratch, 'out-bad') }), /does not match SHA256SUMS/);
  });

  test('a missing archive stops the build', () => {
    const missing = join(scratch, 'missing');
    fakeRelease(missing);
    rmSync(join(missing, 'ssoxy-aarch64-pc-windows-msvc.zip'));
    assert.throws(() => build({ version: '1.2.3', assets: missing, out: join(scratch, 'out-missing') }), /is missing/);
  });

  test('a version that is not a release version is refused', () => {
    assert.throws(() => build({ version: 'v1.2.3', assets, out: join(scratch, 'out-v') }), /not a release version/);
  });
});

describe('launcher', () => {
  const key = `${process.platform}-${process.arch}`;
  const exe = process.platform === 'win32' ? 'ssoxy.exe' : 'ssoxy';

  // node_modules/ssoxy/bin/ssoxy.js, and the platform package beside it if `program` is given.
  function install(name, program) {
    const root = join(scratch, name, 'node_modules');
    mkdirSync(join(root, 'ssoxy', 'bin'), { recursive: true });
    copyFileSync(launcher, join(root, 'ssoxy', 'bin', 'ssoxy.js'));
    if (program) {
      const dir = join(root, '@ssoxy', key);
      mkdirSync(join(dir, 'bin'), { recursive: true });
      writeFileSync(join(dir, 'package.json'), JSON.stringify({ name: `@ssoxy/${key}`, version: '1.2.3' }));
      program(join(dir, 'bin', exe));
    }
    return join(root, 'ssoxy', 'bin', 'ssoxy.js');
  }

  test('runs the platform package program with the arguments and exits with its code', () => {
    const script = install('launch', (file) => {
      if (process.platform === 'win32') {
        // Windows runs only a real executable: node itself stands in for the program.
        copyFileSync(process.execPath, file);
      } else {
        writeFileSync(file, '#!/bin/sh\necho "args: $*"\nexit 7\n');
        chmodSync(file, 0o644); // the launcher sets the executable bit npm may have dropped
      }
    });
    const args = process.platform === 'win32' ? ['-e', 'console.log("args: a b"); process.exit(7)', 'a', 'b'] : ['a', 'b'];
    const result = spawnSync(process.execPath, [script, ...args], { encoding: 'utf8' });
    assert.equal(result.status, 7);
    assert.match(result.stdout, /args: a b/);
  });

  test('passes a stop signal on to the program and ends with it', { skip: process.platform === 'win32' }, async () => {
    // The program writes its pid, then waits. An MCP host that stops the launcher must stop it too.
    const pidFile = join(scratch, 'signal-pid');
    const script = install('signal', (file) => {
      writeFileSync(file, `#!/bin/sh\necho $$ > "${pidFile}"\nexec sleep 30\n`);
      chmodSync(file, 0o755);
    });
    const launched = spawn(process.execPath, [script], { stdio: 'ignore' });
    const ended = new Promise((resolve) => launched.on('exit', (code, signal) => resolve({ code, signal })));
    for (let i = 0; i < 100 && !existsSync(pidFile); i++) await new Promise((r) => setTimeout(r, 50));
    await new Promise((r) => setTimeout(r, 100));
    const pid = Number(readFileSync(pidFile, 'utf8'));
    launched.kill('SIGTERM');
    assert.deepEqual(await ended, { code: null, signal: 'SIGTERM' });
    await new Promise((r) => setTimeout(r, 200));
    assert.throws(() => process.kill(pid, 0), { code: 'ESRCH' }, 'the program is gone');
  });

  test("leaves a Ctrl-C to the program: the launcher waits for it and does not signal it again", { skip: process.platform === 'win32' }, async () => {
    // A terminal signals launcher and program alike, so the launcher only has to stay alive.
    const log = join(scratch, 'sigint-log');
    const script = install('sigint', (file) => {
      writeFileSync(file, `#!/bin/sh\ntrap 'echo int >> "${log}"' INT\ni=0\nwhile [ $i -lt 15 ]; do sleep 0.1; i=$((i+1)); done\n`);
      chmodSync(file, 0o755);
    });
    const launched = spawn(process.execPath, [script], { stdio: 'ignore' });
    const ended = new Promise((resolve) => launched.on('exit', (code, signal) => resolve({ code, signal })));
    await new Promise((r) => setTimeout(r, 500));
    launched.kill('SIGINT');
    assert.deepEqual(await ended, { code: 0, signal: null });
    assert.equal(existsSync(log), false, 'the program was not signalled');
  });

  test('without the platform package it says where to install ssoxy instead', () => {
    const script = install('missing-platform');
    const result = spawnSync(process.execPath, [script, '--version'], { encoding: 'utf8' });
    assert.equal(result.status, 1);
    assert.match(result.stderr, new RegExp(`no build of ssoxy came with this install for ${key}`));
    assert.match(result.stderr, /ssoxy\.felipecrs\.com\/getting-started\/install/);
  });
});
