// Checks the directory of sites: the form of each entry, and that its address answers.
import { readFile } from "node:fs/promises";
import { pathToFileURL } from "node:url";

/** What is wrong with the list itself. */
export function mistakes(sites) {
  const found = [];
  const seen = new Set();
  let last = "";
  for (const [at, site] of sites.entries()) {
    const label = site?.name || `entry ${at + 1}`;
    const keys = Object.keys(site ?? {});
    if (keys.join() !== "name,url,description") found.push(`${label}: an entry has name, url and description, in this order`);
    if (keys.some((key) => typeof site[key] !== "string" || !site[key].trim())) found.push(`${label}: no field may be empty`);
    if (!URL.canParse(site?.url)) {
      found.push(`${label}: ${site?.url} is no address`);
      continue;
    }
    const url = new URL(site.url);
    if (url.protocol !== "https:") found.push(`${label}: the address must start with https`);
    if (url.search || url.hash || url.username) found.push(`${label}: the address must have no parameters`);
    if (seen.has(url.href)) found.push(`${label}: ${url.href} is listed twice`);
    seen.add(url.href);
    if (last.localeCompare(site.name, "en", { sensitivity: "base" }) > 0) found.push(`${label}: belongs in front of ${last}`);
    last = site.name;
  }
  return found;
}

/** Asks an address up to three times. A site may be slow or restart. */
export async function visit(url, { tries = 3, wait = 5000, timeout = 20000 } = {}) {
  let reason = "";
  for (let i = 0; i < tries; i++) {
    if (i) await new Promise((resolve) => setTimeout(resolve, wait));
    try {
      const response = await fetch(url, {
        headers: { "user-agent": "snapper-directory-check (+https://snapper.turtletech.us/community/)" },
        signal: AbortSignal.timeout(timeout),
      });
      await response.body?.cancel();
      if (response.ok) return { ok: true, note: "answers" };
      // Cloudflare asks a program to prove that it is a person. The address exists.
      if (response.headers.get("cf-mitigated") === "challenge") return { ok: true, note: "answers, but lets no program in" };
      reason = `status ${response.status}`;
    } catch (error) {
      reason = error.cause?.code ?? error.name;
    }
  }
  return { ok: false, note: reason };
}

export async function check(sites, options) {
  const problems = mistakes(sites);
  const visits = await Promise.all(sites.map(async ({ name, url }) => ({ name, url, ...await visit(url, options) })));
  for (const { name, url, ok, note } of visits) {
    if (!ok) problems.push(`${name}: ${url} does not answer (${note})`);
  }
  return { problems, visits };
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const sites = JSON.parse(await readFile(new URL("src/lib/community.json", import.meta.url), "utf8"));
  const { problems, visits } = await check(sites);
  for (const { url, note } of visits) console.log(`${url} ${note}`);
  for (const problem of problems) console.error(process.env.GITHUB_ACTIONS ? `::error::${problem}` : problem);
  process.exitCode = problems.length ? 1 : 0;
}
