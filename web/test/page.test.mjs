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

test("the built page carries the content security policy", () => {
  const html = read("index.html");
  assert.ok(html.includes(csp), "meta policy missing");
  assert.equal(html.includes("__CSP__"), false);
  assert.match(html, /Your text stays in this browser\. It is not uploaded\./);
  assert.match(html, /<script type="module" src="app\.js"><\/script>/);
  assert.equal((html.match(/<script/g) || []).length, 1);
  assert.equal(html.includes("onclick="), false);
  assert.equal(html.includes("style="), false);
  assert.equal(html.includes("<style"), false);

  const headers = read("_headers");
  assert.ok(headers.includes(csp));
  assert.ok(headers.includes("frame-ancestors 'none'"));
  assert.ok(headers.includes("Referrer-Policy: no-referrer"));
});

test("page script does not call the network", () => {
  const app = fs.readFileSync(path.join(web, "src", "app.js"), "utf8");
  for (const banned of ["fetch(", "XMLHttpRequest", "WebSocket", "sendBeacon", "EventSource"]) {
    assert.equal(app.includes(banned), false, banned);
  }
  assert.match(app, /localStorage\.setItem\(\s*"snapper-theme"/);
  const sets = app.match(/localStorage\.setItem/g) || [];
  assert.equal(sets.length, 1);

  const worker = fs.readFileSync(path.join(web, "src", "sw.js"), "utf8");
  for (const banned of ["XMLHttpRequest", "WebSocket", "sendBeacon", "http://", "https://"]) {
    assert.equal(worker.includes(banned), false, banned);
  }
});

test("dist text files do not name another origin", () => {
  const files = ["index.html", "app.js", "app.css", "sw.js", "_headers"];
  for (const name of files) {
    const text = read(name);
    assert.equal(/https?:\/\//.test(text), false, name);
  }
  const svg = read("favicon.svg").replace('xmlns="http://www.w3.org/2000/svg"', "");
  assert.equal(/https?:\/\//.test(svg), false, "favicon.svg");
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
});
