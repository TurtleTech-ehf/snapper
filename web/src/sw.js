// build.sh replaces __BUILD__ with a digest of the shipped files, so a new
// release opens a new cache and the worker drops the old one.
const CACHE = "snapper-web-__BUILD__";
const FILES = [
  "",
  "index.html",
  "app.css",
  "app.js",
  "favicon.svg",
  "favicon.ico",
  "snapper_logo.png",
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
      .then((cache) => cache.addAll(FILES.map((file) => scopeUrl(file).href)))
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) => Promise.all(keys.filter((key) => key !== CACHE).map((key) => caches.delete(key))))
      .then(() => self.clients.claim()),
  );
});

async function networkFirst(request) {
  const cache = await caches.open(CACHE);
  try {
    const fresh = await fetch(request);
    if (fresh.ok) await cache.put(request, fresh.clone());
    return fresh;
  } catch {
    const hit = await cache.match(request);
    if (hit) return hit;
    return new Response("Offline, and this file is not cached.", {
      status: 503,
      headers: { "Content-Type": "text/plain; charset=utf-8" },
    });
  }
}

async function cacheFirst(request) {
  const cache = await caches.open(CACHE);
  const hit = await cache.match(request);
  if (hit) return hit;
  try {
    const fresh = await fetch(request);
    if (fresh.ok) await cache.put(request, fresh.clone());
    return fresh;
  } catch {
    return new Response("Offline, and this file is not cached.", {
      status: 503,
      headers: { "Content-Type": "text/plain; charset=utf-8" },
    });
  }
}

self.addEventListener("fetch", (event) => {
  const request = event.request;
  if (request.method !== "GET") return;
  const rel = relativePath(new URL(request.url));
  if (rel == null) return;
  if (isShell(rel)) {
    event.respondWith(networkFirst(request));
    return;
  }
  if (isNeuralAsset(rel)) {
    event.respondWith(cacheFirst(request));
  }
});
