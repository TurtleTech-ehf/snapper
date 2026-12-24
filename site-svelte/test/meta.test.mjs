import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { readdirSync, readFileSync } from "node:fs";
import http from "node:http";
import path from "node:path";
import { test } from "node:test";
import { dist, open, resolve } from "./serve.mjs";

const require = createRequire(import.meta.url);
const reader = require("../../packages/sembr/package.json");
const archive = `${reader.name.replace(/^@/, "").replaceAll("/", "-")}-${reader.version}.tgz`;

const ORIGIN = "https://snapper.turtletech.us";
const read = (file) => readFileSync(path.join(dist, file), "utf8");
const decode = (text) => text.replace(/&#(\d+);|&#x([0-9a-f]+);/gi, (_, d, x) => String.fromCodePoint(d ? Number(d) : parseInt(x, 16)))
  .replaceAll("&quot;", '"').replaceAll("&lt;", "<").replaceAll("&gt;", ">").replaceAll("&amp;", "&");

/** The attributes of every tag of one kind. */
function tags(html, name) {
  return [...html.matchAll(new RegExp(`<${name}\\b([^>]*)>`, "g"))].map(([, text]) =>
    Object.fromEntries([...text.matchAll(/([\w:-]+)="([^"]*)"/g)].map(([, key, value]) => [key, decode(value)])));
}

function facts(file) {
  const html = read(file);
  const head = html.slice(0, html.indexOf("</head>"));
  const metas = tags(head, "meta");
  const values = (key) => metas.filter((meta) => (meta.name ?? meta.property) === key).map((meta) => meta.content);
  return {
    file,
    title: [...head.matchAll(/<title>([^<]*)<\/title>/g)].map((match) => decode(match[1])),
    canonical: tags(head, "link").filter((link) => link.rel === "canonical").map((link) => link.href),
    robots: values("robots"),
    values,
    data: [...html.matchAll(/<script type="application\/ld\+json">([\s\S]*?)<\/script>/g)].map((match) => JSON.parse(match[1])),
  };
}

const pages = readdirSync(dist, { recursive: true })
  .filter((file) => file.endsWith(".html") && !file.split(path.sep).some((part) => part.startsWith("_")))
  .map(facts);
// Lists that Sphinx makes. They are no pages to land on.
const utility = (page) => /(?:^|\/)(?:genindex|search|404)\.html$/.test(page.file);
const content = pages.filter((page) => !utility(page));

const sitemaps = ["sitemap.xml", "docs/sitemap.xml", "docs/is/sitemap.xml", "docs/pl/sitemap.xml"];
const listed = sitemaps.flatMap((file) => [...read(file).matchAll(/<loc>([^<]*)<\/loc>/g)].map((match) => match[1]));

/** The file that answers a public address without a redirect. */
function answers(address) {
  assert.ok(address.startsWith(`${ORIGIN}/`), address);
  const { file } = resolve(new URL(address).pathname);
  assert.ok(file, `${address} does not answer`);
  return path.relative(dist, file);
}

test("every page has one title and one description of its own", () => {
  assert.ok(content.length > 50, `${content.length} pages`);
  const known = new Map();
  for (const page of content) {
    assert.equal(page.title.length, 1, page.file);
    const description = page.values("description");
    assert.equal(description.length, 1, `${page.file} has ${description.length} descriptions`);
    assert.ok(description[0].length >= 40 && description[0].length <= 170, `${page.file}: ${description[0].length} ${description[0]}`);
    // A page that is not translated yet has the same text in each language.
    const language = /^docs\/(is|pl)\//.exec(page.file)?.[1] ?? "en";
    const key = `${language}\n${page.title[0]}\n${description[0]}`;
    assert.equal(known.get(key), undefined, `${page.file} repeats ${known.get(key)}`);
    known.set(key, page.file);
  }
});

test("every page names the address that serves it", () => {
  for (const page of content) {
    assert.equal(page.canonical.length, 1, `${page.file} has ${page.canonical.length} canonical addresses`);
    assert.equal(answers(page.canonical[0]), page.file);
    assert.deepEqual(page.values("og:url"), page.canonical, page.file);
  }
});

test("every page has a preview with an image that exists", () => {
  for (const page of content) {
    for (const key of ["og:title", "og:description", "og:image", "og:image:alt", "og:type", "twitter:card"]) {
      const found = page.values(key);
      assert.equal(found.length, 1, `${page.file} has ${found.length} ${key}`);
      assert.ok(found[0], `${page.file} ${key}`);
    }
    assert.equal(page.values("twitter:card")[0], "summary_large_image", page.file);
    const image = readFileSync(path.join(dist, answers(page.values("og:image")[0])));
    assert.equal(image.readUInt32BE(16), 1200, page.file);
    assert.equal(image.readUInt32BE(20), 630, page.file);
  }
});

test("the sitemaps list every page once and nothing that redirects or is missing", () => {
  assert.equal(new Set(listed).size, listed.length, "an address is listed twice");
  const files = listed.map(answers);
  assert.deepEqual(files.filter((file) => /(?:genindex|search)\.html$/.test(file)), []);
  assert.deepEqual(content.map((page) => page.file).filter((file) => !files.includes(file)), []);
});

test("robots.txt names every sitemap", () => {
  const named = [...read("robots.txt").matchAll(/^Sitemap: (.*)$/gm)].map((match) => match[1]);
  assert.deepEqual(named.map(answers).sort(), [...sitemaps].sort());
});

test("a page that is missing is not for search engines", () => {
  assert.deepEqual(facts("404.html").robots, ["noindex"]);
  for (const page of pages.filter((page) => /(?:genindex|search)\.html$/.test(page.file))) {
    assert.deepEqual(page.robots, ["noindex"], page.file);
  }
});

test("the reader package, the page and the assembled site name one version", async () => {
  const named = [...read("community/index.html").matchAll(/turtletech-sembr-[\d.]+\.tgz/g)].map((match) => match[0]);
  assert.ok(named.length >= 1, "the community page does not name the reader archive");
  assert.deepEqual([...new Set(named)], [archive], named.join(" "));
  const packed = readdirSync(dist).filter((file) => /^turtletech-sembr-.*\.tgz$/.test(file));
  assert.deepEqual(packed, [archive]);
  if (reader.version !== "0.1.0") {
    assert.match(read("_redirects"), new RegExp(`^/turtletech-sembr-0\\.1\\.0\\.tgz /${archive} 301$`, "m"));
  }
  const site = await open();
  try {
    const redirected = await new Promise((done, reject) => {
      http.get(`${site.base}/turtletech-sembr-0.1.0.tgz`, (response) => {
        response.resume();
        done({ status: response.statusCode, location: response.headers.location });
      }).on("error", reject);
    });
    assert.equal(redirected.status, 301);
    assert.equal(redirected.location, `/${archive}`);
    const file = await new Promise((done, reject) => {
      http.get(`${site.base}/${archive}`, (response) => {
        const chunks = [];
        response.on("data", (chunk) => chunks.push(chunk));
        response.on("end", () => done({ status: response.statusCode, size: Buffer.concat(chunks).length }));
      }).on("error", reject);
    });
    assert.equal(file.status, 200);
    assert.ok(file.size > 0);
  } finally {
    await site.close();
  }
});

test("the structured data agrees with the page", () => {
  const release = /^version = "([^"]+)"/m.exec(readFileSync(new URL("../../Cargo.toml", import.meta.url), "utf8"))[1];
  for (const page of pages.filter((page) => page.data.length)) {
    for (const item of page.data.flatMap((data) => data["@graph"] ?? [data])) {
      assert.ok(item["@type"], page.file);
      if (item.softwareVersion) assert.equal(item.softwareVersion, release);
      if (item["@type"] === "WebPage" || item["@type"] === "CollectionPage") assert.equal(item.url, page.canonical[0]);
    }
  }
  // The page about websites says so, next to the data about the program.
  const types = (file) => facts(file).data.flatMap((data) => data["@graph"] ?? [data]).map((item) => item["@type"]);
  assert.ok(types("index.html").includes("SoftwareApplication"));
  assert.ok(types("community/index.html").includes("WebPage"));
  assert.ok(types("community/sites/index.html").includes("CollectionPage"));
});
