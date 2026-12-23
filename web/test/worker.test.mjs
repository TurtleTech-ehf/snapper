import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const code = fs.readFileSync(path.resolve(here, "../src/sw.js"), "utf8");
const SCOPE = "https://app.example.test/";
const CURRENT = "snapper-web-__BUILD__";

/** Runs the real worker with a stand-in network and cache storage. */
function worker({ fetch, put, open, names = [] } = {}) {
  const listeners = new Map();
  const stored = new Map(names.map((name) => [name, new Map()]));
  const key = (request) => (typeof request === "string" ? request : request.url);
  const added = [];
  const caches = {
    keys: async () => [...stored.keys()],
    delete: async (name) => stored.delete(name),
    open: async (name) => {
      if (open) await open();
      if (!stored.has(name)) stored.set(name, new Map());
      const entries = stored.get(name);
      return {
        match: async (request) => entries.get(key(request))?.clone(),
        put: async (request, response) => {
          if (put) await put(response);
          // The specification refuses a partial response.
          if (response.status === 206) throw new TypeError("Partial response");
          entries.set(key(request), response);
        },
        addAll: async (requests) => { added.push(...requests); },
      };
    },
  };
  const self = {
    registration: { scope: SCOPE },
    addEventListener: (name, run) => listeners.set(name, run),
    skipWaiting: async () => {},
    clients: { claim: async () => {} },
  };
  vm.runInNewContext(code, { self, caches, fetch, URL, Set, Response, Request, Promise });
  async function dispatch(name, event = {}) {
    const waits = [];
    let answer;
    listeners.get(name)({
      ...event,
      waitUntil: (work) => waits.push(work),
      respondWith: (response) => { answer = response; },
    });
    const response = await answer;
    // The worker stays alive for work that it announces before it answers.
    await Promise.all(waits);
    return response;
  }
  return {
    stored,
    added,
    activate: () => dispatch("activate"),
    install: () => dispatch("install"),
    get: (file) => dispatch("fetch", { request: new Request(SCOPE + file) }),
  };
}

const answer = (text, status = 200) => async () => new Response(text, { status });
const full = async () => { throw new DOMException("no space left", "QuotaExceededError"); };
const offline = async () => { throw new TypeError("Failed to fetch"); };

test("a file reaches the page when the cache cannot store it", async () => {
  const app = worker({ fetch: answer("new"), put: full, names: [CURRENT] });
  app.stored.get(CURRENT).set(SCOPE + "app.js", new Response("old"));
  assert.equal(await (await app.get("app.js")).text(), "new");
  const model = await app.get("models/en.onnx");
  assert.equal(model.status, 200);
  assert.equal(await model.text(), "new");
});

test("a part of a file reaches the page and stays out of the cache", async () => {
  const app = worker({ fetch: answer("part", 206) });
  const model = await app.get("models/en.onnx");
  assert.equal(model.status, 206);
  assert.equal(await model.text(), "part");
  assert.equal(app.stored.get(CURRENT).size, 0);
});

test("a file reaches the page when cache storage is blocked", async () => {
  const blocked = async () => { throw new DOMException("denied", "SecurityError"); };
  const app = worker({ fetch: answer("new"), open: blocked });
  assert.equal(await (await app.get("app.js")).text(), "new");
  assert.equal(await (await app.get("models/en.onnx")).text(), "new");
});

test("the cache answers only when the network fails", async () => {
  let network = answer("new");
  const app = worker({ fetch: (request) => network(request) });
  assert.equal(await (await app.get("app.js")).text(), "new");
  network = offline;
  assert.equal(await (await app.get("app.js")).text(), "new");
  assert.equal((await app.get("app.css")).status, 503);
  assert.equal((await app.get("models/de.onnx")).status, 503);
});

test("a new release removes its own old caches and no others", async () => {
  const app = worker({ names: ["snapper-web-0123456789abcdef", CURRENT, "other-app-v1", "snapper"] });
  await app.activate();
  assert.deepEqual([...app.stored.keys()].sort(), ["other-app-v1", "snapper", CURRENT].sort());
});

test("a new release does not fill its cache with files of the last one", async () => {
  const app = worker();
  await app.install();
  assert.ok(app.added.length > 10);
  // The browser may hold app.js or the wasm file for an hour.
  for (const request of app.added) assert.equal(request.cache, "no-cache", request.url ?? request);
});
