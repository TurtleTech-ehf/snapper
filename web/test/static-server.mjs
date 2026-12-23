import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, "../dist");
const csp = fs.readFileSync(path.resolve(here, "../csp.txt"), "utf8").trim();
const headerCsp = `${csp}; frame-ancestors 'none'`;
const port = Number(process.env.PORT || 4173);
const host = "127.0.0.1";

const types = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".svg": "image/svg+xml",
  ".wasm": "application/wasm",
  ".woff2": "font/woff2",
  ".txt": "text/plain; charset=utf-8",
};

function fileFor(pathname) {
  let rel = decodeURIComponent(pathname);
  if (rel.includes("\0")) return null;
  if (rel === "/favicon.ico") rel = "/favicon.svg";
  rel = rel.replace(/^\/+/, "");
  if (rel === "" || rel.endsWith("/")) rel += "index.html";
  const file = path.resolve(root, rel);
  const rootPrefix = root.endsWith(path.sep) ? root : root + path.sep;
  if (file !== root && !file.startsWith(rootPrefix)) return null;
  return file;
}

const server = http.createServer((req, res) => {
  const method = req.method || "";
  if (method !== "GET" && method !== "HEAD") {
    res.writeHead(405, { "Content-Type": "text/plain; charset=utf-8" });
    res.end("method not allowed");
    return;
  }
  const url = new URL(req.url || "/", `http://${host}:${port}`);
  const file = fileFor(url.pathname);
  const known = file && fs.existsSync(file) && fs.statSync(file).isFile();
  // Cloudflare Pages answers an unknown address with 404.html.
  const shown = known ? file : path.join(root, "404.html");
  const body = fs.readFileSync(shown);
  const ext = path.extname(shown);
  res.writeHead(known ? 200 : 404, {
    "Content-Type": types[ext] || "application/octet-stream",
    "Content-Length": body.length,
    "Content-Security-Policy": headerCsp,
    "X-Content-Type-Options": "nosniff",
    "Referrer-Policy": "no-referrer",
    "X-Frame-Options": "DENY",
    "Cross-Origin-Resource-Policy": "same-origin",
    "Cross-Origin-Opener-Policy": "same-origin",
    "Cache-Control": "no-store",
  });
  if (method === "HEAD") res.end();
  else res.end(body);
});

server.listen(port, host, () => {
  process.stdout.write(`listening on http://${host}:${port}\n`);
});
