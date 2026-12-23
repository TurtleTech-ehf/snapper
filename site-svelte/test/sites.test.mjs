import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import http from "node:http";
import { after, before, test } from "node:test";
import { check, mistakes, visit } from "../check-sites.mjs";

let server;
let base;
let calls = 0;
before(async () => {
  server = http.createServer((request, response) => {
    calls++;
    if (request.url === "/moved") return response.writeHead(301, { location: "/fine" }).end();
    if (request.url === "/guarded") return response.writeHead(403, { "cf-mitigated": "challenge" }).end();
    if (request.url === "/restarts" && calls < 3) return response.writeHead(502).end();
    const status = { "/fine": 200, "/restarts": 200, "/private": 403 }[request.url] ?? 404;
    response.writeHead(status).end();
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  base = `http://127.0.0.1:${server.address().port}`;
});
after(() => server.close());

const quick = { wait: 1 };

test("an address answers directly, after a move, or with a question for people", async () => {
  for (const path of ["/fine", "/moved", "/guarded"]) assert.equal((await visit(base + path, quick)).ok, true, path);
  calls = 0;
  assert.equal((await visit(`${base}/restarts`, quick)).ok, true);
});

test("a page that is gone, a closed page and a host without a server are reported", async () => {
  assert.deepEqual(await visit(`${base}/gone`, quick), { ok: false, note: "status 404" });
  assert.deepEqual(await visit(`${base}/private`, quick), { ok: false, note: "status 403" });
  const closed = http.createServer();
  await new Promise((done) => closed.listen(0, "127.0.0.1", done));
  const { port } = closed.address();
  await new Promise((done) => closed.close(done));
  assert.deepEqual(await visit(`http://127.0.0.1:${port}/`, quick), { ok: false, note: "ECONNREFUSED" });
  const { problems } = await check([{ name: "Gone", url: `${base}/gone`, description: "A page" }], quick);
  assert.equal(problems.at(-1), `Gone: ${base}/gone does not answer (status 404)`);
});

test("mistakes in the list are named", () => {
  const good = { name: "B", url: "https://b.example/", description: "Text" };
  assert.deepEqual(mistakes([good]), []);
  assert.equal(mistakes([good, { ...good, name: "A", url: "https://a.example/" }]).length, 1);
  assert.equal(mistakes([good, { ...good, name: "C" }]).length, 1);
  assert.equal(mistakes([{ ...good, url: "http://b.example/" }]).length, 1);
  assert.equal(mistakes([{ ...good, url: "https://b.example/?from=me" }]).length, 1);
  assert.equal(mistakes([{ ...good, url: "b.example" }]).length, 1);
  assert.equal(mistakes([{ ...good, description: " " }]).length, 1);
  assert.equal(mistakes([{ name: "B", url: "https://b.example/" }]).length, 1);
});

test("the published list has no mistakes", async () => {
  const sites = JSON.parse(await readFile(new URL("../src/lib/community.json", import.meta.url), "utf8"));
  assert.deepEqual(mistakes(sites), []);
});
