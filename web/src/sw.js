const CACHE = "snapper-web-v1";
const FILES = [
  "",
  "index.html",
  "app.css",
  "app.js",
  "favicon.svg",
  "snapper_fmt.js",
  "snapper_fmt_bg.wasm",
  "sw.js",
];

function scopeUrl(file) {
  return new URL(file, self.registration.scope);
}

function isAsset(url) {
  const scope = new URL(self.registration.scope);
  if (url.origin !== scope.origin || url.search || url.username || url.password) {
    return false;
  }
  if (!url.pathname.startsWith(scope.pathname)) return false;
  const rel = url.pathname.slice(scope.pathname.length);
  return rel === "" || rel === "index.html" || FILES.includes(rel);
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

self.addEventListener("fetch", (event) => {
  const request = event.request;
  if (request.method !== "GET") return;
  const url = new URL(request.url);
  if (!isAsset(url)) return;
  event.respondWith(
    (async () => {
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
    })(),
  );
});
