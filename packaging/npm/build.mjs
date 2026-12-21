#!/usr/bin/env node
// Builds the npm packages of a ssoxy release from the release's own archives: one `ssoxy` package
// with a small launcher, and one `@ssoxy/<os>-<cpu>` package per platform that carries the program
// (ADR 0088). It publishes nothing; packaging/npm/README.md has the steps.
//
//   node packaging/npm/build.mjs --version 0.16.0 --assets <dir> --out <dir>
//
// <dir> holds the release's assets (`gh release download v0.16.0 -D <dir>`): the six archives and
// SHA256SUMS. Each archive is checked against SHA256SUMS before it is unpacked.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmodSync, copyFileSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

const here = dirname(fileURLToPath(import.meta.url));

// The release's targets (.github/workflows/ci.yaml, job `build`) and the names npm gives their
// OS and CPU. crates/ssoxy/tests/install_channels.rs fails when the two lists differ.
export const PLATFORMS = [
  { target: 'x86_64-unknown-linux-gnu', os: 'linux', cpu: 'x64', libc: 'glibc' },
  { target: 'aarch64-unknown-linux-gnu', os: 'linux', cpu: 'arm64', libc: 'glibc' },
  { target: 'aarch64-apple-darwin', os: 'darwin', cpu: 'arm64' },
  { target: 'x86_64-apple-darwin', os: 'darwin', cpu: 'x64' },
  { target: 'x86_64-pc-windows-msvc', os: 'win32', cpu: 'x64' },
  { target: 'aarch64-pc-windows-msvc', os: 'win32', cpu: 'arm64' },
];

const sha256 = (file) => createHash('sha256').update(readFileSync(file)).digest('hex');

// Windows ships bsdtar, which opens .zip files too and takes Windows paths. A `tar` earlier on the
// PATH, such as Git for Windows', is GNU tar and takes neither. On Linux, GNU tar opens only
// .tar.gz, so a .zip goes to unzip.
export const TAR = process.platform === 'win32' ? join(process.env.SystemRoot ?? 'C:\\Windows', 'System32', 'tar.exe') : 'tar';

function unpack(archive, dir) {
  if (archive.endsWith('.zip') && process.platform === 'linux') {
    execFileSync('unzip', ['-q', archive, '-d', dir]);
  } else {
    execFileSync(TAR, ['-xf', archive, '-C', dir]);
  }
}

export function build({ version, assets, out }) {
  if (!/^\d+\.\d+\.\d+([-+][0-9A-Za-z.+-]+)?$/.test(version)) throw new Error(`'${version}' is not a release version`);
  const sums = new Map(
    readFileSync(join(assets, 'SHA256SUMS'), 'utf8')
      .split('\n')
      .filter(Boolean)
      .map((line) => line.split(/\s+/).reverse()),
  );
  const scratch = mkdtempSync(join(tmpdir(), 'ssoxy-npm-'));
  const repository = { type: 'git', url: 'git+https://github.com/felipecrs/ssoxy.git' };
  const optionalDependencies = {};
  try {
    for (const { target, os, cpu, libc } of PLATFORMS) {
      const windows = os === 'win32';
      const archive = join(assets, `ssoxy-${target}.${windows ? 'zip' : 'tar.gz'}`);
      const expected = sums.get(`ssoxy-${target}.${windows ? 'zip' : 'tar.gz'}`);
      if (!existsSync(archive)) throw new Error(`${archive} is missing`);
      if (!expected) throw new Error(`SHA256SUMS has no digest for ${archive}`);
      if (sha256(archive) !== expected) throw new Error(`${archive} does not match SHA256SUMS`);

      const unpacked = join(scratch, target);
      mkdirSync(unpacked);
      unpack(archive, unpacked);

      const name = `@ssoxy/${os}-${cpu}`;
      const dir = join(out, `${os}-${cpu}`);
      rmSync(dir, { recursive: true, force: true });
      mkdirSync(join(dir, 'bin'), { recursive: true });
      const exe = windows ? 'ssoxy.exe' : 'ssoxy';
      copyFileSync(join(unpacked, exe), join(dir, 'bin', exe));
      if (!windows) chmodSync(join(dir, 'bin', exe), 0o755);
      // The overlay's font is Inter, under the SIL Open Font License, whose notice goes with it.
      copyFileSync(join(unpacked, 'Inter-LICENSE.txt'), join(dir, 'Inter-LICENSE.txt'));
      copyFileSync(join(here, '..', '..', 'LICENSE'), join(dir, 'LICENSE'));
      writeFileSync(
        join(dir, 'package.json'),
        JSON.stringify(
          {
            name,
            version,
            description: `The ssoxy program for ${os} ${cpu}. Install ssoxy, not this package.`,
            homepage: 'https://ssoxy.felipecrs.com',
            repository,
            license: 'MIT',
            os: [os],
            cpu: [cpu],
            ...(libc && { libc: [libc] }),
            files: ['bin', 'LICENSE', 'Inter-LICENSE.txt'],
            // Yarn Plug'n'Play keeps packages in zip files, where a program can't run.
            preferUnplugged: true,
          },
          null,
          2,
        ) + '\n',
      );
      optionalDependencies[name] = version;
    }

    const main = join(out, 'ssoxy');
    rmSync(main, { recursive: true, force: true });
    cpSync(join(here, 'ssoxy'), main, { recursive: true });
    copyFileSync(join(here, '..', '..', 'LICENSE'), join(main, 'LICENSE'));
    const manifest = JSON.parse(readFileSync(join(main, 'package.json'), 'utf8'));
    writeFileSync(join(main, 'package.json'), JSON.stringify({ ...manifest, version, optionalDependencies }, null, 2) + '\n');
    return { main, platforms: Object.keys(optionalDependencies) };
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const { values } = parseArgs({ options: { version: { type: 'string' }, assets: { type: 'string' }, out: { type: 'string' } } });
  if (!values.version || !values.assets || !values.out) {
    console.error('usage: node build.mjs --version X.Y.Z --assets <dir with the release assets> --out <dir>');
    process.exit(2);
  }
  const { platforms } = build({ version: values.version, assets: resolve(values.assets), out: resolve(values.out) });
  console.log(`built ssoxy@${values.version} and ${platforms.join(', ')} in ${resolve(values.out)}`);
}
