import { createHash } from 'node:crypto';
import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const scriptSource = "script-src 'self' ";
const cspMeta = /<meta http-equiv="content-security-policy" content="([^"]+)"\s*\/?>/g;

function inlineBootstrapHashes(name, html) {
  const policies = Array.from(html.matchAll(cspMeta));
  const inlineScripts = Array.from(html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi))
    .filter((match) => {
      const attrs = match[1];
      if (/\bsrc\s*=/i.test(attrs)) return false;
      if (/\btype\s*=\s*["']application\/(?:ld\+json|json)["']/i.test(attrs)) return false;
      return match[2].trim().length > 0;
    });
  if (inlineScripts.length === 0) return [];
  if (policies.length !== 1) {
    throw new Error(`${name} has inline scripts without a single Kit CSP meta tag`);
  }
  const hashes = [];
  for (const match of inlineScripts) {
    const body = match[2];
    if (!body.includes('kit.start(')) {
      throw new Error(`${name} contains an unexpected inline script outside SvelteKit bootstrap`);
    }
    const digest = createHash('sha256').update(body).digest('base64');
    const hash = `'sha256-${digest}'`;
    if (!policies[0][1].includes(hash) || (policies[0].index ?? 0) >= (match.index ?? 0)) {
      throw new Error(`${name} Kit CSP meta tag and bootstrap script hash disagree`);
    }
    hashes.push(hash);
  }
  return hashes;
}

export function buildHeaders(source, documents) {
  const headers = source.split('\n');
  let targetIndex = -1;
  let inRootBlock = false;
  for (let i = 0; i < headers.length; i += 1) {
    const trimmed = headers[i].trim();
    if (trimmed === '/*') {
      inRootBlock = true;
      continue;
    }
    if (inRootBlock && trimmed && !headers[i].startsWith(' ') && !headers[i].startsWith('\t')) {
      break;
    }
    if (inRootBlock && /^\s*content-security-policy:/i.test(headers[i])) {
      targetIndex = i;
      break;
    }
  }
  if (targetIndex < 0 || headers[targetIndex].split(scriptSource).length !== 2) {
    throw new Error('Expected one root Content-Security-Policy with script-src in static/_headers');
  }
  const hashes = new Set();
  for (const [name, html] of documents) {
    if (name === '404.html') continue;
    for (const hash of inlineBootstrapHashes(name, html)) {
      hashes.add(hash);
    }
  }
  if (hashes.size > 0) {
    const allow = `script-src 'self' ${[...hashes].sort().join(' ')} `;
    headers[targetIndex] = headers[targetIndex].replace(scriptSource, allow);
  }
  if (Buffer.byteLength(headers[targetIndex]) > 2000) {
    throw new Error('Root Content-Security-Policy header exceeds Cloudflare Pages 2000-byte line limit');
  }
  return headers.join('\n');
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const build = fileURLToPath(new URL('../build/', import.meta.url));
  const source = readFileSync(new URL('../static/_headers', import.meta.url), 'utf8');
  const pages = new Map();
  for (const name of readdirSync(build, { recursive: true, encoding: 'utf8' })) {
    if (name.endsWith('.html')) pages.set(name, readFileSync(join(build, name), 'utf8'));
  }
  const output = buildHeaders(source, pages);
  writeFileSync(join(build, '_headers'), output);
  console.log('Stamped strict CSP bootstrap hashes across', pages.size, 'HTML pages');
}
