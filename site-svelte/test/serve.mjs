// Serves the assembled site the way Cloudflare Pages does: a folder ends with a
// slash, a page has no suffix, and an unknown address gets 404.html.
import { existsSync, readFileSync, statSync } from "node:fs";
import http from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

export const dist = process.env.SITE_DIR ?? fileURLToPath(new URL("../../dist", import.meta.url));
const types = {
  ".css": "text/css", ".html": "text/html; charset=utf-8", ".ico": "image/x-icon", ".js": "text/javascript",
  ".json": "application/json", ".png": "image/png", ".svg": "image/svg+xml", ".txt": "text/plain; charset=utf-8",
  ".wasm": "application/wasm", ".webp": "image/webp", ".woff2": "font/woff2", ".xml": "application/xml",
};
const isFile = (file) => existsSync(file) && statSync(file).isFile();

function redirects() {
  const file = path.join(dist, "_redirects");
  if (!isFile(file)) return [];
  return readFileSync(file, "utf8").split("\n").flatMap((line) => {
    const text = line.split("#")[0].trim();
    if (!text) return [];
    const [from, to, code] = text.split(/\s+/);
    if (!from || !to) return [];
    return [{ from, to, code: Number(code) || 302 }];
  });
}

/** Wait until the transitions and animations that are running have ended. */
export async function settled(page, limit = 3000) {
  await page.evaluate(async (limit) => {
    const deadline = performance.now() + limit;
    const running = () => document.getAnimations().filter((animation) => {
      const state = animation.playState;
      return state === "running" || state === "pending";
    });
    const describe = () => running().map((animation) => {
      const el = animation.effect && animation.effect.target;
      if (el && typeof el.className === "string" && el.className) return el.className;
      return (el && el.tagName) || "document";
    }).join(", ");
    for (;;) {
      const animations = running();
      if (animations.length === 0) {
        await new Promise((resolve) => requestAnimationFrame(resolve));
        if (running().length === 0) return;
        continue;
      }
      if (performance.now() >= deadline) {
        throw new Error(`animations still running after ${limit}ms: ${describe() || "unknown"}`);
      }
      const left = Math.max(0, deadline - performance.now());
      await Promise.race([
        Promise.all(animations.map((animation) => animation.finished.catch(() => {}))),
        new Promise((resolve) => setTimeout(resolve, left)),
      ]);
    }
  }, limit);
}

export function resolve(pathname) {
  const file = path.join(dist, path.normalize(decodeURIComponent(pathname)));
  if (pathname.endsWith("/")) return { file: isFile(`${file}index.html`) ? `${file}index.html` : null };
  if (isFile(file)) return { file };
  if (isFile(`${file}.html`)) return { file: `${file}.html` };
  if (isFile(`${file}/index.html`)) return { redirect: `${pathname}/` };
  return { file: null };
}

/** A server and a browser that send nothing to other hosts. */
export async function open(browserType = chromium) {
  if (!isFile(path.join(dist, "index.html"))) {
    throw new Error(`${dist} has no site. Run scripts/assemble_site.sh first.`);
  }
  const rules = redirects();
  const server = http.createServer((request, response) => {
    const { pathname } = new URL(request.url, "http://localhost");
    const rule = rules.find((item) => item.from === pathname);
    if (rule) return response.writeHead(rule.code, { location: rule.to }).end();
    const { file, redirect } = resolve(pathname);
    if (redirect) return response.writeHead(308, { location: redirect }).end();
    const shown = file ?? path.join(dist, "404.html");
    response.writeHead(file ? 200 : 404, { "content-type": types[path.extname(shown)] ?? "application/octet-stream" });
    response.end(readFileSync(shown));
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  const base = `http://127.0.0.1:${server.address().port}`;
  const browser = await browserType.launch();

  async function page(address, { width = 1440, height = 900, system = "light", chosen, ...options } = {}) {
    const context = await browser.newContext({
      viewport: { width, height }, colorScheme: system, reducedMotion: "reduce", ...options,
    });
    await context.route("**/*", (route) => {
      const url = new URL(route.request().url());
      if (url.origin === base) return route.continue();
      // The pages name their own public address. Answer it from the build.
      if (url.origin === "https://snapper.turtletech.us") {
        const { file } = resolve(url.pathname);
        if (file) {
          return route.fulfill({
            path: file,
            contentType: types[path.extname(file)],
            headers: { "access-control-allow-origin": "*" },
          });
        }
      }
      return route.abort();
    });
    if (chosen) {
      await context.addInitScript((theme) => {
        localStorage.setItem("snapper-theme", theme);
        localStorage.setItem("_theme", theme);
      }, chosen);
    }
    const tab = await context.newPage();
    if (address) {
      await tab.goto(base + address, { waitUntil: "load" });
      await settled(tab);
    }
    return tab;
  }
  return { base, page, async close() { await browser.close(); server.close(); } };
}

export const widths = [390, 835, 1440];
export const modes = [
  { system: "light" }, { system: "dark" },
  { system: "light", chosen: "dark" }, { system: "dark", chosen: "light" },
];
