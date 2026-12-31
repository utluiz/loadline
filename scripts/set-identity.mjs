// Sets who publishes loadline: the GitHub owner, and optionally the repository
// name, the npm scope and the contact address. Run it once, before the first
// release. It rewrites every file that mentions the placeholders.
//
//   node scripts/set-identity.mjs acme
//   node scripts/set-identity.mjs acme --repo loadline --npm-scope @acme --contact oss@acme.example
//   node scripts/set-identity.mjs --check      # exit 1 if placeholders are left

import { execFileSync } from 'node:child_process';
import { readFileSync, statSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

// Written in halves so that this file does not match itself.
const OWNER = 'your_github' + '_org';
const CONTACT = 'maintainers@example' + '.invalid';
const SCOPE = '@loadline';
const REPO = 'loadline';

const root = execFileSync('git', ['rev-parse', '--show-toplevel'], { encoding: 'utf8' }).trim();

function usage(code) {
  console.error(
    [
      'usage: set-identity <github-owner> [--repo NAME] [--npm-scope @SCOPE] [--contact ADDRESS]',
      '       set-identity --check',
    ].join('\n'),
  );
  process.exit(code);
}

/** Text files that belong to the repository, tracked or about to be. */
function files() {
  const listed = execFileSync('git', ['ls-files', '-co', '--exclude-standard', '-z'], { cwd: root, encoding: 'utf8' });
  const result = [];
  for (const file of listed.split('\0')) {
    if (!file || file === 'Cargo.lock' || file === 'mise.lock') continue;
    const path = join(root, file);
    try {
      if (!statSync(path).isFile()) continue;
    } catch {
      continue;
    }
    const content = readFileSync(path);
    // Binary files have NUL bytes; text files do not.
    if (content.includes(0)) continue;
    result.push({ file, path, text: content.toString('utf8') });
  }
  return result;
}

const args = process.argv.slice(2);
if (args.includes('--check')) {
  const left = files().filter(({ text }) => text.includes(OWNER) || text.includes(CONTACT));
  if (left.length === 0) {
    console.log('The publisher is set.');
    process.exit(0);
  }
  console.error('The publisher is not set yet. Placeholders remain in:');
  for (const { file } of left) console.error(`  ${file}`);
  console.error('Run: mise run identity -- <github-owner> --contact <address>');
  process.exit(1);
}

let owner = '';
let repo = REPO;
let scope = '';
let contact = '';
for (let i = 0; i < args.length; i++) {
  const value = () => args[++i] || usage(2);
  if (args[i] === '--repo') repo = value();
  else if (args[i] === '--npm-scope') scope = value();
  else if (args[i] === '--contact') contact = value();
  else if (args[i] === '-h' || args[i] === '--help') usage(0);
  else if (args[i].startsWith('-')) usage(2);
  else owner = args[i];
}
if (!owner) usage(2);
if (!/^[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?$/.test(owner)) {
  console.error(`\`${owner}\` is not a GitHub user or organization name`);
  process.exit(2);
}
if (scope && !/^@[a-z0-9][a-z0-9._-]*$/.test(scope)) {
  console.error('the npm scope looks like @acme');
  process.exit(2);
}

// Container image names and Pages hosts are lower case whatever the owner is called.
const lower = owner.toLowerCase();
const all = (text, from, to) => text.split(from).join(to);
let changed = 0;
for (const { path, text } of files()) {
  let next = text;
  next = all(next, `ghcr.io/${OWNER}/${REPO}`, `ghcr.io/${lower}/${repo.toLowerCase()}`);
  next = all(next, `${OWNER}.github.io/${REPO}`, `${lower}.github.io/${repo}`);
  next = all(next, `${OWNER}/${REPO}`, `${owner}/${repo}`);
  next = all(next, OWNER, owner);
  if (contact) next = all(next, CONTACT, contact);
  if (scope) next = all(next, `${SCOPE}/`, `${scope}/`);
  if (next !== text) {
    writeFileSync(path, next);
    changed++;
  }
}

console.log(`GitHub repository: ${owner}/${repo}`);
if (scope) console.log(`npm scope:         ${scope}`);
console.log(`Contact address:   ${contact || 'not set (pass --contact; the code of conduct needs one)'}`);
console.log(`${changed} file${changed === 1 ? '' : 's'} changed. Review with: git diff --stat`);
