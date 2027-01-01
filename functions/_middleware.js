const CONTENT_SIGNAL = "ai-train=yes, search=yes, ai-input=yes";

function parseAcceptEntry(raw) {
  const parts = raw.split(";").map((s) => s.trim()).filter(Boolean);
  const type = (parts[0] || "").toLowerCase();
  let q = 1;
  for (let i = 1; i < parts.length; i++) {
    const [k, v] = parts[i].split("=").map((s) => s.trim());
    if (k === "q" && v !== undefined) {
      const parsed = Number.parseFloat(v);
      if (Number.isFinite(parsed) && parsed >= 0 && parsed <= 1) q = parsed;
    }
  }
  return { type, q };
}

function prefersMarkdown(acceptHeader) {
  if (!acceptHeader) return false;
  let mdQ = 0;
  let htmlQ = 0;
  for (const part of acceptHeader.split(",")) {
    const { type, q } = parseAcceptEntry(part);
    if (type === "text/markdown" || type === "text/x-markdown") {
      if (q > mdQ) mdQ = q;
    } else if (type === "text/html" || type === "application/xhtml+xml") {
      if (q > htmlQ) htmlQ = q;
    }
  }
  return mdQ > 0 && mdQ >= htmlQ;
}

function estimateTokens(text) {
  return String(Math.max(1, Math.ceil(text.length / 4)));
}

export async function onRequest(context) {
  const { request, next, env } = context;
  const url = new URL(request.url);
  const pathname = url.pathname;

  if (pathname.startsWith("/.well-known/")) {
    const res = await next();
    const ct = res.headers.get("content-type") || "";
    if (res.status === 200 && ct.includes("text/html")) {
      return new Response("Not Found\n", {
        status: 404,
        headers: {
          "content-type": "text/plain; charset=utf-8",
          "cache-control": "public, max-age=300",
        },
      });
    }
    return res;
  }

  if (
    (request.method === "GET" || request.method === "HEAD") &&
    prefersMarkdown(request.headers.get("accept")) &&
    (pathname === "/" || pathname.endsWith("/") || pathname.endsWith(".html"))
  ) {
    const targetPath = pathname.startsWith("/docs/") ? "/docs/llms.txt" : "/llms.txt";
    const assetUrl = new URL(targetPath, url.origin);
    const mdRes = env && env.ASSETS ? await env.ASSETS.fetch(assetUrl) : await fetch(assetUrl);
    if (mdRes.ok) {
      const body = await mdRes.text();
      const headers = new Headers({
        "content-type": "text/markdown; charset=utf-8",
        "strict-transport-security": "max-age=31536000; includeSubDomains",
        "x-content-type-options": "nosniff",
        "access-control-allow-origin": "*",
        "cross-origin-resource-policy": "cross-origin",
        "vary": "Accept",
        "content-signal": CONTENT_SIGNAL,
        "x-markdown-tokens": estimateTokens(body),
        "cache-control": "public, max-age=300, must-revalidate",
        "link": '</llms.txt>; rel="alternate"; type="text/markdown", </.well-known/agent-skills/index.json>; rel="describedby"; type="application/json", </.well-known/api-catalog>; rel="api-catalog"; type="application/linkset+json"',
      });
      return new Response(request.method === "HEAD" ? null : body, {
        status: 200,
        headers,
      });
    }
  }

  const response = await next();
  const contentType = response.headers.get("content-type") || "";
  if (contentType.includes("text/html")) {
    const headers = new Headers(response.headers);
    const vary = headers.get("vary");
    if (!vary) {
      headers.set("vary", "Accept");
    } else if (!vary.toLowerCase().includes("accept")) {
      headers.set("vary", `${vary}, Accept`);
    }
    return new Response(response.body, {
      status: response.status,
      statusText: response.statusText,
      headers,
    });
  }
  return response;
}
