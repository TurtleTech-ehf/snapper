import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const web = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const dist = path.join(web, "dist");
const csp = fs.readFileSync(path.join(web, "csp.txt"), "utf8").trim();

function read(name) {
  return fs.readFileSync(path.join(dist, name), "utf8");
}

test("the docs partial and the site shell set data-errors", () => {
  const repo = path.resolve(web, "..");
  const tag =
    '<script defer src="https://antics-api.turtletech.us/antics.js" data-errors="true"></script>';
  const partial = fs.readFileSync(
    path.join(repo, "docs/source/_templates/partials/extra-head.html"),
    "utf8",
  );
  const shell = fs.readFileSync(path.join(repo, "site-svelte/src/app.html"), "utf8");
  assert.ok(partial.includes(tag), "docs partial");
  assert.ok(shell.includes(tag), "site shell");
});

const antics = "https://antics-api.turtletech.us/antics.js";

const eventCall =
  /\bantics\s*(?:\??\.\s*event|(?:\?\.)?\s*\[\s*["']event["']\s*\])\s*(?:\?\.)?\s*\(/;

// The script finds itself by the same two path forms (antics.js:13).
// A browser treats a comment with no closer as running to the end of the file.
function loaders(text) {
  const bare = text.replace(/<!--[\s\S]*?(?:-->|$)/g, "");
  const found = [];
  for (const tag of bare.matchAll(/<script\b([^>]*)>/gi)) {
    const src = /(?:^|\s)src\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+))/i.exec(tag[1]);
    const value = src ? (src[1] ?? src[2] ?? src[3]) : "";
    if (value.includes("/antics.js") || value.includes("/antics/h/")) found.push(value);
  }
  return { bare, found };
}

test("each page shell loads Antics once and adds no outbound event", () => {
  const repo = path.resolve(web, "..");
  const files = [
    "docs/source/_templates/partials/extra-head.html",
    "site-svelte/src/app.html",
    "web/src/index.html",
  ];
  for (const file of files) {
    const text = fs.readFileSync(path.join(repo, file), "utf8");
    const { bare, found } = loaders(text);
    assert.deepEqual(found, [antics], file + " loads Antics once");
    assert.equal(eventCall.test(bare), false, file + " sends its own event");
    assert.equal(bare.includes("Outbound Link"), false, file + " duplicates the outbound event");
  }
});

test("the loader check ignores comments and counts both loader paths", () => {
  const tag = '<script defer src="' + antics + '" data-errors="true"></script>';
  assert.deepEqual(loaders(tag).found, [antics]);
  const commented = "<!-- " + tag + " antics.event( Outbound Link -->" + tag;
  assert.deepEqual(loaders(commented).found, [antics]);
  assert.equal(eventCall.test(loaders(commented).bare), false);
  assert.equal(loaders(commented).bare.includes("Outbound Link"), false);
  assert.deepEqual(loaders('<script src="https://example.org/my-antics.js"></script>').found, []);
  assert.deepEqual(loaders('<script data-src="' + antics + '"></script>').found, []);
  const otherHost = loaders('<script src="https://example.org/antics.js"></script>').found;
  assert.deepEqual(otherHost, ["https://example.org/antics.js"]);
  assert.notDeepEqual(otherHost, [antics]);
  const second = tag + '<script src="https://example.org/antics/h/abc"></script>';
  assert.equal(loaders(second).found.length, 2);
  const query = tag + '<script src="' + antics + '?x=1"></script>';
  assert.equal(loaders(query).found.length, 2);
  const inline = tag + "<script>antics.event('x')</script>";
  assert.equal(loaders(inline).found.length, 1);
  assert.equal(eventCall.test(loaders(inline).bare), true);
  assert.equal(eventCall.test("antics . event ("), true);
  assert.equal(eventCall.test('antics["event"]('), true);
  assert.equal(eventCall.test("antics['event']("), true);
  assert.equal(eventCall.test("antics?.event("), true);
  assert.equal(eventCall.test("antics.event?.("), true);
  assert.equal(eventCall.test('antics?.["event"]('), true);
  assert.equal(eventCall.test("antics.events("), false);
  assert.deepEqual(loaders("<!-- " + tag).found, []);
  assert.deepEqual(loaders(tag + "<!-- " + tag).found, [antics]);
  const unquoted = tag + "<script src=" + antics + "></script>";
  assert.deepEqual(loaders(unquoted).found, [antics, antics]);
  assert.deepEqual(loaders("<script src='" + antics + "'></script>").found, [antics]);
});

test("the built page carries the content security policy", () => {
  const html = read("index.html");
  assert.ok(html.includes(csp), "meta policy missing");
  assert.equal(html.includes("__CSP__"), false);
  assert.match(html, /Your text stays in this browser\. It is not uploaded\./);
  assert.match(html, /<script defer src="https:\/\/antics-api\.turtletech\.us\/antics\.js" data-errors="true"><\/script>/);
  const appSri = createHash("sha384").update(fs.readFileSync(path.join(dist, "app.js"))).digest("base64");
  assert.ok(
    html.includes(`<script type="module" src="app.js" integrity="sha384-${appSri}" crossorigin="anonymous"></script>`),
    "app.js SRI attribute missing or mismatched",
  );
  assert.match(html, /<script type="application\/ld\+json">/);
  assert.equal((html.match(/<script/g) || []).length, 3);
  assert.equal(html.includes("onclick="), false);
  assert.equal(html.includes("style="), false);
  assert.equal(html.includes("<style"), false);

  const security = read(".well-known/security.txt");
  assert.ok(security.includes("-----BEGIN PGP SIGNED MESSAGE-----"), "security.txt must be OpenPGP clearsigned");
  assert.ok(security.includes("Canonical: https://app.snapper.turtletech.us/.well-known/security.txt"));

  const headers = read("_headers");
  assert.ok(headers.includes(csp));
  assert.ok(headers.includes("frame-ancestors 'none'"));
  assert.ok(headers.includes("Referrer-Policy: no-referrer"));
});

test("page script only fetches same-origin files", () => {
  const app = fs.readFileSync(path.join(web, "src", "app.js"), "utf8");
  for (const banned of ["XMLHttpRequest", "WebSocket", "sendBeacon", "EventSource", "http://", "https://"]) {
    assert.equal(app.includes(banned), false, banned);
  }
  assert.match(app, /fetch\(url\.href\)/);
  assert.match(app, /new URL\(rel, document\.baseURI\)/);
  assert.match(app, /url\.origin !== location\.origin/);
  assert.match(app, /import\("\.\/snapper_neural\.js"\)/);
  assert.match(app, /localStorage\.setItem\(\s*"snapper-theme"/);
  const sets = app.match(/localStorage\.setItem/g) || [];
  assert.equal(sets.length, 1);

  const worker = fs.readFileSync(path.join(web, "src", "sw.js"), "utf8");
  for (const banned of ["XMLHttpRequest", "WebSocket", "sendBeacon", "http://", "https://"]) {
    assert.equal(worker.includes(banned), false, banned);
  }
  assert.match(worker, /models\/en\.onnx/);
});

test("the page and the worker share one cache name stamped by the build", () => {
  const pattern = /const CACHE = "snapper-web-([0-9a-f]{16})";/;
  const app = read("app.js").match(pattern);
  const worker = read("sw.js").match(pattern);
  assert.ok(app, "app.js cache name was not stamped");
  assert.ok(worker, "sw.js cache name was not stamped");
  assert.equal(app[1], worker[1]);
  for (const name of ["app.js", "sw.js"]) {
    assert.equal(read(name).includes("__BUILD__"), false, name);
  }
});

test("dist assets stay same-origin and index only links to Snapper/TurtleTech", () => {
  const files = ["app.js", "app.css", "sw.js"];
  for (const name of files) {
    const text = read(name);
    assert.equal(/https?:\/\//.test(text), false, name);
  }
  const headersWithoutAntics = read("_headers").replaceAll(
    "https://antics-api.turtletech.us",
    "",
  );
  assert.equal(/https?:\/\//.test(headersWithoutAntics), false, "_headers");
  const svg = read("favicon.svg").replace('xmlns="http://www.w3.org/2000/svg"', "");
  assert.equal(/https?:\/\//.test(svg), false, "favicon.svg");

  const html = read("index.html");
  assert.ok(html.includes('rel="canonical" href="https://app.snapper.turtletech.us/"'), "canonical missing");
  assert.ok(html.includes('property="og:image" content="https://app.snapper.turtletech.us/og-card.png"'), "og:image missing");
  assert.ok(html.includes('name="twitter:card" content="summary_large_image"'), "twitter:card missing");
  assert.ok(html.includes('href="https://snapper.turtletech.us/"'), "Snapper backlink missing");
  assert.ok(html.includes('src="snapper_logo.png"'), "Snapper logo missing");
  assert.ok(html.includes('href="https://turtletech.us/"'), "TurtleTech backlink missing");
  assert.ok(
    html.includes('<script defer src="https://antics-api.turtletech.us/antics.js" data-errors="true"></script>'),
    "Antics script missing",
  );
  const allowedHrefs = new Set([
    "https://app.snapper.turtletech.us/",
    "https://snapper.turtletech.us/",
    "https://snapper.turtletech.us/docs/",
    "https://turtletech.us/",
    "https://antics.turtletech.us/",
    "https://github.com/TurtleTech-ehf/snapper",
  ]);
  const allowedMeta = new Set([
    "https://app.snapper.turtletech.us/",
    "https://app.snapper.turtletech.us/og-card.png",
  ]);
  const allowedJsonLd = new Set([
    "https://schema.org",
    "https://app.snapper.turtletech.us/",
    "https://app.snapper.turtletech.us/og-card.png",
    "https://snapper.turtletech.us/",
    "https://turtletech.us/",
  ]);
  const jsonLdMatch = html.match(/<script type="application\/ld\+json">([\s\S]*?)<\/script>/);
  assert.ok(jsonLdMatch, "JSON-LD script missing");
  const jsonLdStart = jsonLdMatch.index ?? -1;
  const jsonLdEnd = jsonLdStart + jsonLdMatch[0].length;
  for (const match of html.matchAll(/https?:\/\/[^\s"'<>;]+/g)) {
    const url = match[0];
    const start = match.index ?? 0;
    const prefix = html.slice(Math.max(0, start - 9), start);
    if (start >= jsonLdStart && start < jsonLdEnd && allowedJsonLd.has(url)) {
      continue;
    }
    if (url === "https://antics-api.turtletech.us/antics.js") {
      assert.ok(prefix.endsWith('src="'), `non-src Antics script URL in index.html: ${url}`);
      continue;
    }
    if (url === "https://antics-api.turtletech.us") {
      continue;
    }
    if (allowedMeta.has(url) && prefix.endsWith('content="')) {
      continue;
    }
    assert.ok(allowedHrefs.has(url), `unexpected URL in index.html: ${url}`);
    assert.ok(prefix.endsWith('href="'), `non-href URL in index.html: ${url}`);
  }
  assert.ok(fs.statSync(path.join(dist, "snapper_logo.png")).size > 0);
  assert.ok(fs.statSync(path.join(dist, "favicon.ico")).size > 0);
  assert.ok(fs.statSync(path.join(dist, "og-card.png")).size > 0);
  assert.ok(read("robots.txt").includes("Sitemap: https://app.snapper.turtletech.us/sitemap.xml"));
  assert.ok(read("sitemap.xml").includes("<loc>https://app.snapper.turtletech.us/</loc>"));
  assert.ok(read("llms.txt").includes("# Snapper Web"));
});

test("the built site names the pages hostname and the pinned models", () => {
  assert.equal(read("CNAME").trim(), "app.snapper.turtletech.us");
  const pins = fs.readFileSync(path.join(web, "model-pins.txt"), "utf8");
  const wanted = new Map();
  for (const line of pins.split("\n")) {
    if (!line || line.startsWith("#")) continue;
    const [lang, hash] = line.trim().split(/\s+/);
    wanted.set(lang, hash);
  }
  assert.deepEqual([...wanted.keys()].sort(), ["de", "en", "fr"]);
  for (const [lang, hash] of wanted) {
    const file = path.join(dist, "models", `${lang}.onnx`);
    const digest = createHash("sha256").update(fs.readFileSync(file)).digest("hex");
    assert.equal(digest, hash, lang);
  }
  const fetchScript = fs.readFileSync(path.join(web, "fetch-models.sh"), "utf8");
  assert.match(
    fetchScript,
    /https:\/\/raw\.githubusercontent\.com\/bminixhofer\/nnsplit\/12d648ff9d48224c42b9e62400b934f042f77160\/models/,
  );
});

test("the content security policy serves fonts from this origin", () => {
  const expected = [
    "default-src 'self'",
    "script-src 'self' 'wasm-unsafe-eval' https://antics-api.turtletech.us",
    "script-src-attr 'none'",
    "style-src 'self'",
    "style-src-attr 'none'",
    "img-src 'self'",
    "font-src 'self'",
    "connect-src 'self' https://antics-api.turtletech.us",
    "worker-src 'self'",
    "manifest-src 'self'",
    "object-src 'none'",
    "base-uri 'none'",
    "form-action 'none'",
    "frame-src 'none'",
  ].join("; ");
  assert.equal(csp, expected);
  assert.equal(fs.readFileSync(path.join(web, "csp.txt"), "utf8").trim(), expected);
  assert.equal(read("index.html").includes("fonts.googleapis"), false);
  assert.equal(read("app.css").includes("fonts.googleapis"), false);
});

test("self-hosted fonts are same-origin woff2", () => {
  const css = read("app.css");
  assert.equal(css.includes("fonts.googleapis"), false);
  assert.equal(css.includes("@import"), false);
  assert.match(css, /font-display:\s*swap/);
  assert.match(css, /ui-sans-serif/);
  assert.match(css, /system-ui/);
  assert.match(css, /ui-monospace/);
  assert.match(css, /--sans:\s*"Atkinson Hyperlegible Next"/);
  assert.match(css, /--mono:\s*"JetBrains Mono"/);
  const faces = [
    ["Atkinson Hyperlegible Next", "400", "fonts/atkinson-hyperlegible-next-400.woff2"],
    ["Atkinson Hyperlegible Next", "500", "fonts/atkinson-hyperlegible-next-500.woff2"],
    ["Atkinson Hyperlegible Next", "600", "fonts/atkinson-hyperlegible-next-600.woff2"],
    ["Atkinson Hyperlegible Next", "700", "fonts/atkinson-hyperlegible-next-700.woff2"],
    ["Atkinson Hyperlegible Next", "800", "fonts/atkinson-hyperlegible-next-800.woff2"],
    ["JetBrains Mono", "400", "fonts/jetbrains-mono-400.woff2"],
  ];
  let total = 0;
  for (const [family, weight, name] of faces) {
    assert.match(css, new RegExp(`font-family:\\s*"${family}"`));
    assert.match(css, new RegExp(`font-weight:\\s*${weight}`));
    assert.ok(css.includes(`url("${name}")`), name);
    assert.equal(name.includes("://"), false);
    const buf = fs.readFileSync(path.join(dist, name));
    assert.equal(buf.subarray(0, 4).toString(), "wOF2", name);
    assert.ok(buf.length < 200 * 1024, `${name} is ${buf.length}`);
    assert.ok(buf.length < 1024 * 1024, `${name} is ${buf.length}`);
    total += buf.length;
    assert.ok(read("sw.js").includes(name), name);
    assert.ok(read("_headers").includes(`/fonts/${path.basename(name)}`), name);
  }
  assert.ok(total < 150 * 1024, total);
  for (const license of ["AtkinsonHyperlegibleNext-OFL.txt", "JetBrainsMono-OFL.txt"]) {
    const text = fs.readFileSync(path.join(dist, "fonts", license), "utf8");
    assert.match(text, /SIL Open Font License/);
  }
  const pins = fs.readFileSync(path.join(web, "fonts-pins.txt"), "utf8");
  assert.match(pins, /atkinson-hyperlegible-next\/7925f50f649b3813257faf2f4c0b381011f434f1\//);
  assert.match(pins, /JetBrainsMono\/releases\/download\/v2\.304\/JetBrainsMono-2\.304\.zip/);
  assert.match(fs.readFileSync(path.join(web, "build.sh"), "utf8"), /fetch-fonts\.sh/);
  assert.match(read("sw.js"), /snapper-web-[0-9a-f]{16}/);
});

test("the copied wasm matches the wasm-pack output", () => {
  const hash = (file) => createHash("sha256").update(fs.readFileSync(file)).digest("hex");
  assert.equal(
    hash(path.join(dist, "snapper_fmt_bg.wasm")),
    hash(path.join(web, "pkg", "snapper_fmt_bg.wasm")),
  );
  assert.equal(
    hash(path.join(dist, "snapper_fmt.js")),
    hash(path.join(web, "pkg", "snapper_fmt.js")),
  );
  assert.ok(fs.statSync(path.join(dist, "snapper_fmt_bg.wasm")).size > 0);
  assert.equal(
    hash(path.join(dist, "snapper_neural_bg.wasm")),
    hash(path.join(web, "pkg-neural", "snapper_neural_bg.wasm")),
  );
  assert.equal(
    hash(path.join(dist, "snapper_neural.js")),
    hash(path.join(web, "pkg-neural", "snapper_neural.js")),
  );
});

test("an unknown address has a page of its own", () => {
  // Without 404.html the host answers every address with the app and status 200.
  const html = read("404.html");
  assert.ok(html.includes(csp), "meta policy missing");
  assert.match(html, /<meta name="robots" content="noindex">/);
  assert.match(html, /<main[ >]/);
  assert.match(html, /<a href="\/">/);
  // The address may have any depth, so files are named from the root.
  for (const [, file] of html.matchAll(/(?:href|src)="([^"]*)"/g)) assert.match(file, /^\//, file);
  assert.equal(/<script|style=|<style|https?:\/\//.test(html.replace(csp, "")), false);
});

test("the page describes itself for search and for links", () => {
  const html = read("index.html");
  const value = (key) => new RegExp(`(?:name|property)="${key}" content="([^"]*)"`).exec(html)?.[1];
  const title = /<title>([^<]*)<\/title>/.exec(html)[1];
  assert.equal(value("og:title"), title);
  assert.equal(value("twitter:title"), title);
  assert.ok(value("description").length <= 170, value("description"));
  assert.equal(value("og:description"), value("description"));
  assert.ok(value("og:image:alt"), "og:image:alt");
  const data = JSON.parse(/<script type="application\/ld\+json">([\s\S]*?)<\/script>/.exec(html)[1]);
  assert.equal(data.offers.price, "0");
  assert.equal(data.description, value("description"));
});

test("pictures are no larger than the page needs", () => {
  assert.ok(fs.statSync(path.join(dist, "snapper_logo.png")).size < 12_000);
  // Only a phone that puts the page on its home screen loads the large icon.
  assert.match(read("index.html"), /<link rel="apple-touch-icon" href="apple-touch-icon.png">/);
  assert.equal(read("sw.js").includes("apple-touch-icon"), false);
});

test("the footer links to the statistics service that the page uses", () => {
  const html = read("index.html");
  const link = /<a href="https:\/\/antics\.turtletech\.us\/"[^>]*>\s*<img src="antics-badge\.svg"[^>]*>/.exec(html);
  assert.ok(link, "no link to Antics");
  assert.match(link[0], /alt="Stats by Antics"/);
  assert.ok(fs.statSync(path.join(dist, "antics-badge.svg")).size > 0);
  assert.ok(read("sw.js").includes("antics-badge.svg"), "the badge is missing offline");
});
