// Checks that every relative link in the Markdown files and on the landing
// page points at a file that exists, and that `#anchors` name a heading.
// Links to other sites are not followed: this needs no network.
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('..', import.meta.url));
const skip = new Set(['node_modules', 'target', 'dist', '.git']);

function* walk(dir) {
  for (const name of readdirSync(dir)) {
    if (skip.has(name)) continue;
    const path = join(dir, name);
    if (statSync(path).isDirectory()) yield* walk(path);
    else if (/\.(md|html)$/.test(name)) yield path;
  }
}

// The anchor GitHub gives a heading.
function slug(heading) {
  return heading
    .trim()
    .toLowerCase()
    .replace(/<[^>]+>/g, '')
    .replace(/\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/[^\p{L}\p{N}\s_-]/gu, '')
    .replace(/\s/g, '-');
}

const anchorCache = new Map();
function anchors(file) {
  if (anchorCache.has(file)) return anchorCache.get(file);
  const found = new Set();
  const seen = new Map();
  let fenced = false;
  for (const line of readFileSync(file, 'utf8').split('\n')) {
    if (/^\s*(```|~~~)/.test(line)) fenced = !fenced;
    if (fenced) continue;
    const heading = /^#{1,6}\s+(.*?)\s*#*\s*$/.exec(line);
    if (heading) {
      const base = slug(heading[1]);
      const n = seen.get(base) ?? 0;
      seen.set(base, n + 1);
      found.add(n === 0 ? base : `${base}-${n}`);
    }
    for (const id of line.matchAll(/\b(?:id|name)="([^"]+)"/g)) found.add(id[1]);
  }
  anchorCache.set(file, found);
  return found;
}

function links(file, text) {
  const out = [];
  if (file.endsWith('.md')) {
    let fenced = false;
    for (const line of text.split('\n')) {
      if (/^\s*(```|~~~)/.test(line)) fenced = !fenced;
      if (fenced) continue;
      const prose = line.replace(/`[^`]*`/g, '');
      for (const m of prose.matchAll(/\]\(\s*<?([^)\s>]+)>?(?:\s+"[^"]*")?\s*\)/g)) out.push(m[1]);
      for (const m of prose.matchAll(/^\s*\[[^\]]+\]:\s*(\S+)/g)) out.push(m[1]);
      for (const m of prose.matchAll(/\b(?:src|href)="([^"]+)"/g)) out.push(m[1]);
    }
  } else {
    for (const m of text.matchAll(/\b(?:src|href)="([^"]+)"/g)) out.push(m[1]);
  }
  return out;
}

let checked = 0;
const problems = [];
for (const file of walk(root)) {
  const name = relative(root, file);
  // The landing page is published with docs/assets next to it as assets/.
  const onSite = name.startsWith('site/');
  for (const link of links(file, readFileSync(file, 'utf8'))) {
    if (/^(?:[a-z][a-z0-9+.-]*:|\/\/)/i.test(link)) continue;
    checked += 1;
    const [path, anchor] = link.split('#');
    let target = file;
    if (path) {
      if (path.startsWith('/')) {
        problems.push(`${name}: ${link} (absolute path)`);
        continue;
      }
      target = onSite && path.startsWith('assets/')
        ? resolve(root, 'docs', path)
        : resolve(dirname(file), decodeURIComponent(path));
      if (onSite && path === './') continue;
      if (!existsSync(target)) {
        problems.push(`${name}: ${link} (no such file)`);
        continue;
      }
    }
    if (anchor && target.endsWith('.md') && !anchors(target).has(anchor.toLowerCase())) {
      problems.push(`${name}: ${link} (no such heading)`);
    }
  }
}

for (const problem of problems) console.error(problem);
console.log(`${checked} links checked, ${problems.length} problems`);
process.exit(problems.length ? 1 : 0);
