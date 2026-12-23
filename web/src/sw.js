// build.sh replaces __BUILD__ with a digest of the shipped files, so a new
// release opens a new cache and the worker drops the old one.
const CACHE = "snapper-web-__BUILD__";
const CACHE_PREFIX = "snapper-web-";
const FILES = [
  "",
  "index.html",
  "app.css",
  "app.js",
  "favicon.svg",
  "favicon.ico",
  "snapper_logo.png",
  "antics-badge.svg",
  "fonts/atkinson-hyperlegible-next-400.woff2",
  "fonts/atkinson-hyperlegible-next-500.woff2",
  "fonts/atkinson-hyperlegible-next-600.woff2",
  "fonts/atkinson-hyperlegible-next-700.woff2",
  "fonts/atkinson-hyperlegible-next-800.woff2",
  "fonts/jetbrains-mono-400.woff2",
  "snapper_fmt.js",
  "snapper_fmt_bg.wasm",
  "sw.js",
];

const NEURAL = new Set([
  "snapper_neural.js",
  "snapper_neural_bg.wasm",
  "models/en.onnx",
  "models/de.onnx",
  "models/fr.onnx",
]);

function scopeUrl(file) {
  return new URL(file, self.registration.scope);
}

function relativePath(url) {
  const scope = new URL(self.registration.scope);
  if (url.origin !== scope.origin || url.search || url.username || url.password) {
    return null;
  }
  if (!url.pathname.startsWith(scope.pathname)) return null;
  const rel = url.pathname.slice(scope.pathname.length);
  if (rel.includes("..")) return null;
  return rel;
}

function isShell(rel) {
  return rel === "" || rel === "index.html" || FILES.includes(rel);
}

function isNeuralAsset(rel) {
  return NEURAL.has(rel) || rel.startsWith("snippets/");
}

self.addEventListener("install", (event) => {
  event.waitUntil(
    caches
      .open(CACHE)
      // The browser may still hold files of the last release. Ask for each file,
      // so that the new cache does not mix two releases.
      .then((cache) => cache.addAll(FILES.map((file) => new Request(scopeUrl(file).href, { cache: "no-cache" }))))
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      // Cache storage belongs to the whole origin. Other apps keep their caches.
      .then((keys) => keys.filter((key) => key.startsWith(CACHE_PREFIX) && key !== CACHE))
      .then((keys) => Promise.all(keys.map((key) => caches.delete(key))))
      .then(() => self.clients.claim()),
  );
});

async function fromCache(request) {
  try {
    const cache = await caches.open(CACHE);
    return await cache.match(request);
  } catch {
    return undefined;
  }
}

// The page gets its file whether or not the cache can keep a copy. Storage may
// be full or blocked, and a cache takes no partial response.
async function keepCopy(request, response) {
  try {
    const cache = await caches.open(CACHE);
    await cache.put(request, response);
  } catch {
    // The next visit asks the network again.
  }
}

async function fromNetwork(event) {
  const fresh = await fetch(event.request);
  if (fresh.status === 200) event.waitUntil(keepCopy(event.request, fresh.clone()));
  return fresh;
}

function notCached() {
  return new Response("Offline, and this file is not cached.", {
    status: 503,
    headers: { "Content-Type": "text/plain; charset=utf-8" },
  });
}

async function networkFirst(event) {
  try {
    return await fromNetwork(event);
  } catch {
    return (await fromCache(event.request)) || notCached();
  }
}

async function cacheFirst(event) {
  const hit = await fromCache(event.request);
  if (hit) return hit;
  try {
    return await fromNetwork(event);
  } catch {
    return notCached();
  }
}

self.addEventListener("fetch", (event) => {
  const request = event.request;
  if (request.method !== "GET") return;
  const rel = relativePath(new URL(request.url));
  if (rel == null) return;
  if (isShell(rel)) {
    event.respondWith(networkFirst(event));
    return;
  }
  if (isNeuralAsset(rel)) {
    event.respondWith(cacheFirst(event));
  }
});
