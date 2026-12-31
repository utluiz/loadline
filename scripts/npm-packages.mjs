// Assembles what gets published to npm into dist/npm/:
//
//   dist/npm/node           the SDK (sdk/node plus the licence files)
//   dist/npm/linux-x64 ...  one package per platform, holding the binary
//
// The SDK lists the platform packages as optional dependencies, so `npm
// install` fetches the one binary that matches the machine and nothing runs
// at install time.
//
//   node scripts/npm-packages.mjs            # binaries from dist/bin/<target>/
//   node scripts/npm-packages.mjs --check    # only verify that versions agree
//   node scripts/npm-packages.mjs --available   # skip platforms with no binary in dist/ (dry runs)

import { chmodSync, cpSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('..', import.meta.url));
const sdk = JSON.parse(readFileSync(join(root, 'sdk/node/package.json'), 'utf8'));
const scope = sdk.name.split('/')[0];
const version = sdk.version;

const PLATFORMS = [
  { name: 'linux-x64', target: 'x86_64-unknown-linux-musl', os: 'linux', cpu: 'x64', label: 'Linux x64' },
  { name: 'linux-arm64', target: 'aarch64-unknown-linux-musl', os: 'linux', cpu: 'arm64', label: 'Linux arm64' },
  { name: 'darwin-arm64', target: 'aarch64-apple-darwin', os: 'darwin', cpu: 'arm64', label: 'macOS arm64' },
  { name: 'darwin-x64', target: 'x86_64-apple-darwin', os: 'darwin', cpu: 'x64', label: 'macOS x64' },
];

function fail(message) {
  console.error(`npm-packages: ${message}`);
  process.exit(1);
}

// One version everywhere: the workspace, the SDK and what the SDK asks for.
const cargo = /\[workspace\.package\]\s*\nversion = "([^"]+)"/.exec(readFileSync(join(root, 'Cargo.toml'), 'utf8'));
if (!cargo || cargo[1] !== version) fail(`Cargo.toml is at ${cargo && cargo[1]}, sdk/node/package.json at ${version}`);
const wanted = sdk.optionalDependencies || {};
for (const platform of PLATFORMS) {
  const name = `${scope}/${platform.name}`;
  if (wanted[name] !== version) fail(`sdk/node/package.json asks for ${name}@${wanted[name]}, expected ${version}`);
}
if (Object.keys(wanted).length !== PLATFORMS.length) fail('sdk/node/package.json lists a platform this script does not build');
// The JVM SDK is released under the same version, and so is every place that names it.
const artifact = /<artifactId>loadline(?:-example-spring-boot)?<\/artifactId>\s*<version>([^<]+)<\/version>/g;
for (const file of ['sdk/java/pom.xml', 'examples/spring-boot/pom.xml', 'sdk/java/README.md', 'README.md', 'docs/deployment.md']) {
  const named = [...readFileSync(join(root, file), 'utf8').matchAll(artifact)].map((match) => match[1]);
  if (named.length === 0) fail(`${file} does not name a version of the JVM SDK`);
  for (const other of named) {
    if (other !== version) fail(`${file} is at ${other}, sdk/node/package.json at ${version}`);
  }
}
const siteVersions = [...readFileSync(join(root, 'site/index.html'), 'utf8').matchAll(/:loadline:(\d[^<\s]*)/g)];
if (!siteVersions.length || siteVersions.some((match) => match[1] !== version)) {
  fail('site/index.html must name the current JVM SDK version');
}
if (sdk.private) fail('sdk/node/package.json is marked private');
if (sdk.scripts && Object.keys(sdk.scripts).some((s) => /install/.test(s))) fail('the SDK must not run anything at install time');

if (process.argv.includes('--check')) {
  console.log(`versions agree: ${version}`);
  process.exit(0);
}

const out = join(root, 'dist/npm');
rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });
const licences = ['LICENSE'];

// The SDK: exactly what its `files` list names, plus the licence files.
const node = join(out, 'node');
mkdirSync(node);
cpSync(join(root, 'sdk/node/package.json'), join(node, 'package.json'));
for (const entry of sdk.files) {
  if (licences.includes(entry)) continue;
  const source = join(root, 'sdk/node', entry);
  if (!existsSync(source)) fail(`sdk/node/${entry} is listed in package.json but does not exist`);
  cpSync(source, join(node, entry), { recursive: true });
}
for (const file of licences) cpSync(join(root, file), join(node, file));

// The binaries.
const built = [];
for (const platform of PLATFORMS) {
  const binary = join(root, `dist/bin/${platform.target}/loadline`);
  if (!existsSync(binary) && process.argv.includes('--available')) continue;
  built.push(platform.name);
  if (!existsSync(binary)) fail(`${binary} is missing: run scripts/dist.sh ${platform.target} first`);

  const dir = join(out, platform.name);
  mkdirSync(join(dir, 'bin'), { recursive: true });
  cpSync(binary, join(dir, 'bin/loadline'));
  chmodSync(join(dir, 'bin/loadline'), 0o755);
  for (const file of [...licences, 'THIRD_PARTY_NOTICES.md']) cpSync(join(root, file), join(dir, file));
  writeFileSync(
    join(dir, 'README.md'),
    `# ${scope}/${platform.name}\n\nThe [loadline](${sdk.homepage}) binary for ${platform.label}.\n\n` +
      `This package is installed by \`${sdk.name}\` on machines it matches. Depend on \`${sdk.name}\`, not on this.\n`,
  );
  writeFileSync(
    join(dir, 'package.json'),
    `${JSON.stringify(
      {
        name: `${scope}/${platform.name}`,
        version,
        description: `The loadline binary for ${platform.label}`,
        license: sdk.license,
        homepage: sdk.homepage,
        repository: { ...sdk.repository, directory: undefined },
        bugs: sdk.bugs,
        os: [platform.os],
        cpu: [platform.cpu],
        files: ['bin', ...licences, 'THIRD_PARTY_NOTICES.md'],
        publishConfig: sdk.publishConfig,
      },
      null,
      2,
    )}\n`,
  );
}

console.log(`dist/npm: ${[...built, 'node'].join(', ')} (${version})`);
