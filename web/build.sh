#!/usr/bin/env bash
# Compile the formatter to WebAssembly and write the static page to web/dist.
# wasm-pack 0.15.0 and Rust 1.88 (with the wasm32-unknown-unknown target) must be installed.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
web="$root/web"
cd "$root"

if ! command -v wasm-pack >/dev/null 2>&1; then
  echo "wasm-pack 0.15.0 is required. See web/README.md." >&2
  exit 1
fi

# Keep the wasm32 artifacts out of the host target directory.
export CARGO_TARGET_DIR="${SNAPPER_WASM_TARGET_DIR:-$web/.wasm-target}"

bash "$web/fetch-models.sh"
bash "$web/fetch-fonts.sh"

wasm-pack build \
  --target web \
  --out-dir "$web/pkg" \
  --out-name snapper_fmt \
  -- \
  --locked \
  --no-default-features \
  --features wasm

wasm-pack build \
  --target web \
  --out-dir "$web/pkg-neural" \
  --out-name snapper_neural \
  -- \
  --locked \
  --no-default-features \
  --features wasm,wasm-neural

# wasm-pack already runs wasm-opt -O2 with the switches in Cargo.toml.
# A further `wasm-opt -Oz --all-features` is not applied: binaryen 108 and
# 134 then emit a module Node and Chromium refuse to compile, and -Oz with
# the features rustc emits does not shrink the brotli size.

dist="$web/dist"
rm -rf "$dist"
mkdir -p "$dist"

csp="$(tr -d '\n' < "$web/csp.txt")"
sed "s|__CSP__|${csp}|g" "$web/src/index.html" > "$dist/index.html"

sed "s|__CSP__|${csp}|g" "$web/src/404.html" > "$dist/404.html"
cp "$web/src/app.js" "$web/src/app.css" "$web/src/sw.js" "$web/src/favicon.svg" "$web/src/snapper_logo.png" "$dist/"
cp "$root/site-svelte/static/apple-touch-icon.png" "$dist/apple-touch-icon.png"
cp "$root/site-svelte/static/antics-badge.svg" "$dist/antics-badge.svg"
cp "$root/site-svelte/static/favicon.ico" "$dist/favicon.ico"
cp "$root/site-svelte/static/og-card.png" "$dist/og-card.png"
mkdir -p "$dist/fonts"
cp "$web/.font-build/"* "$dist/fonts/"
cp "$web/pkg/snapper_fmt.js" "$web/pkg/snapper_fmt_bg.wasm" "$dist/"
cp "$web/pkg-neural/snapper_neural.js" "$web/pkg-neural/snapper_neural_bg.wasm" "$dist/"

cat > "$dist/robots.txt" <<'EOF'
User-agent: *
Allow: /
Content-Signal: search=yes, ai-input=yes, ai-train=yes

Sitemap: https://app.snapper.turtletech.us/sitemap.xml
EOF

cat > "$dist/sitemap.xml" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">
  <url>
    <loc>https://app.snapper.turtletech.us/</loc>
  </url>
</urlset>
EOF

cat > "$dist/llms.txt" <<'EOF'
# Snapper Web

> In-browser WebAssembly semantic line break formatter for Markdown, LaTeX, Org-mode, reStructuredText, Typst, AsciiDoc, and plaintext. Everything stays in the browser.

## Links
- Web formatter: https://app.snapper.turtletech.us/
- Snapper home: https://snapper.turtletech.us/
- Documentation: https://snapper.turtletech.us/docs/
- Source repository: https://github.com/TurtleTech-ehf/snapper
EOF

mkdir -p "$dist/.well-known/agent-skills/snapper-web"
cp "$web/src/SKILL.md" "$dist/.well-known/agent-skills/snapper-web/SKILL.md"

python3 - "$dist" <<'PY'
import hashlib, json, pathlib, sys
dist = pathlib.Path(sys.argv[1])
def sha(rel):
    return "sha256:" + hashlib.sha256((dist / rel).read_bytes()).hexdigest()
index = {
    "$schema": "https://schemas.agentskills.io/discovery/0.2.0/schema.json",
    "skills": [
        {
            "name": "snapper-web",
            "type": "skill-md",
            "description": "Format prose with semantic line breaks directly inside the browser using Snapper WebAssembly and browser model context tools.",
            "url": "https://app.snapper.turtletech.us/.well-known/agent-skills/snapper-web/SKILL.md",
            "digest": sha(".well-known/agent-skills/snapper-web/SKILL.md"),
        },
    ],
}
(dist / ".well-known/agent-skills/index.json").write_text(
    json.dumps(index, indent=2) + "\n", encoding="utf-8"
)
catalog = {
    "linkset": [
        {
            "anchor": "https://app.snapper.turtletech.us/",
            "service-doc": [
                {
                    "href": "https://app.snapper.turtletech.us/llms.txt",
                    "type": "text/markdown",
                    "title": "Snapper Web Markdown Guide",
                },
                {
                    "href": "https://snapper.turtletech.us/docs/",
                    "type": "text/html",
                    "title": "Snapper Documentation",
                },
            ],
            "describedby": [
                {
                    "href": "https://app.snapper.turtletech.us/.well-known/agent-skills/index.json",
                    "type": "application/json",
                    "title": "Snapper Web Agent Skills Index",
                }
            ],
        }
    ]
}
(dist / ".well-known/api-catalog").write_text(
    json.dumps(catalog, indent=2) + "\n", encoding="utf-8"
)
PY

cp "$web/src/security.txt" "$dist/.well-known/security.txt"

mkdir -p "$dist/models"
while IFS= read -r line || [[ -n "$line" ]]; do
  case "$line" in
    ""|"#"*) continue ;;
  esac
  lang="${line%% *}"
  cp "$web/models/${lang}.onnx" "$dist/models/"
done < "$web/model-pins.txt"
printf '%s\n' "app.snapper.turtletech.us" > "$dist/CNAME"

copy_snippets() {
  local src="$1"
  if [[ -d "$src" ]]; then
    mkdir -p "$dist/snippets"
    cp -a "$src/." "$dist/snippets/"
  fi
}
copy_snippets "$web/pkg/snippets"
copy_snippets "$web/pkg-neural/snippets"

# The cache name carries a digest of every shipped file. The worker serves
# the neural glue, wasm, and models cache-first, so without a new name a
# returning browser would keep running the previous release in neural mode.
build_id="$(
  cd "$dist" &&
    find . -type f ! -name CNAME -print0 | LC_ALL=C sort -z |
    xargs -0 cat | python3 -c 'import hashlib, sys; print(hashlib.sha256(sys.stdin.buffer.read()).hexdigest()[:16])'
)"
for name in app.js sw.js; do
  sed -i.bak "s|__BUILD__|${build_id}|g" "$dist/$name"
  rm -f "$dist/$name.bak"
  if grep -q '__BUILD__' "$dist/$name"; then
    echo "cache name placeholder left in $name" >&2
    exit 1
  fi
done

python3 - "$dist/app.js" "$dist/index.html" <<'PY'
import base64, hashlib, pathlib, sys
app_js = pathlib.Path(sys.argv[1])
index = pathlib.Path(sys.argv[2])
sri = base64.b64encode(hashlib.sha384(app_js.read_bytes()).digest()).decode("ascii")
old = '<script type="module" src="app.js"></script>'
new = f'<script type="module" src="app.js" integrity="sha384-{sri}" crossorigin="anonymous"></script>'
text = index.read_text(encoding="utf-8")
assert old in text, "app.js module script tag missing from dist/index.html"
index.write_text(text.replace(old, new, 1), encoding="utf-8")
PY

{
  echo "/*"
  echo "  Content-Security-Policy: ${csp}; frame-ancestors 'none'"
  echo "  Strict-Transport-Security: max-age=31536000; includeSubDomains"
  echo "  X-Content-Type-Options: nosniff"
  echo "  Referrer-Policy: no-referrer"
  echo "  X-Frame-Options: DENY"
  echo "  Cross-Origin-Resource-Policy: same-origin"
  echo "  Cross-Origin-Opener-Policy: same-origin"
  echo "  Permissions-Policy: interest-cohort=(), browsing-topics=()"
  echo "  No-Vary-Search: params"
  echo "  Content-Signal: ai-train=yes, search=yes, ai-input=yes"
  echo '  Link: </llms.txt>; rel="alternate"; type="text/markdown", </.well-known/agent-skills/index.json>; rel="describedby"; type="application/json", </.well-known/api-catalog>; rel="api-catalog"; type="application/linkset+json"'
  echo ""
  echo "/llms.txt"
  echo "  Content-Type: text/markdown; charset=utf-8"
  echo "  Access-Control-Allow-Origin: *"
  echo "  ! Cross-Origin-Resource-Policy"
  echo "  Cross-Origin-Resource-Policy: cross-origin"
  echo "  Cache-Control: public, max-age=3600, must-revalidate"
  echo ""
  echo "/.well-known/agent-skills/index.json"
  echo "  Content-Type: application/json; charset=utf-8"
  echo "  Access-Control-Allow-Origin: *"
  echo "  ! Cross-Origin-Resource-Policy"
  echo "  Cross-Origin-Resource-Policy: cross-origin"
  echo "  Cache-Control: public, max-age=3600, must-revalidate"
  echo ""
  echo "/.well-known/agent-skills/snapper-web/SKILL.md"
  echo "  Content-Type: text/markdown; charset=utf-8"
  echo "  Access-Control-Allow-Origin: *"
  echo "  ! Cross-Origin-Resource-Policy"
  echo "  Cross-Origin-Resource-Policy: cross-origin"
  echo "  Cache-Control: public, max-age=3600, must-revalidate"
  echo ""
  echo "/.well-known/api-catalog"
  echo "  Content-Type: application/linkset+json; charset=utf-8"
  echo "  Access-Control-Allow-Origin: *"
  echo "  ! Cross-Origin-Resource-Policy"
  echo "  Cross-Origin-Resource-Policy: cross-origin"
  echo "  Cache-Control: public, max-age=3600, must-revalidate"
  echo ""
  echo "/.well-known/security.txt"
  echo "  Content-Type: text/plain; charset=utf-8"
  echo "  Access-Control-Allow-Origin: *"
  echo "  ! Cross-Origin-Resource-Policy"
  echo "  Cross-Origin-Resource-Policy: cross-origin"
  echo "  Cache-Control: public, max-age=3600, must-revalidate"
  echo ""
  echo "/"
  echo "  Cache-Control: public, max-age=300, must-revalidate"
  echo ""
  echo "/index.html"
  echo "  Cache-Control: public, max-age=300, must-revalidate"
  echo ""
  echo "/sw.js"
  echo "  Cache-Control: no-cache"
  echo ""
  echo "/snapper_fmt_bg.wasm"
  echo "  Content-Type: application/wasm"
  echo "  Cache-Control: public, max-age=3600, stale-while-revalidate=86400"
  echo ""
  echo "/snapper_fmt.js"
  echo "  Cache-Control: public, max-age=3600, stale-while-revalidate=86400"
  echo ""
  echo "/snapper_neural_bg.wasm"
  echo "  Content-Type: application/wasm"
  echo "  Cache-Control: public, max-age=3600, stale-while-revalidate=86400"
  echo ""
  echo "/snapper_neural.js"
  echo "  Cache-Control: public, max-age=3600, stale-while-revalidate=86400"
  echo ""
  echo "/models/*"
  echo "  Cache-Control: public, max-age=86400, stale-while-revalidate=604800"
  echo ""
  echo "/app.js"
  echo "  Cache-Control: public, max-age=3600, stale-while-revalidate=86400"
  echo ""
  echo "/app.css"
  echo "  Cache-Control: public, max-age=3600, stale-while-revalidate=86400"
  echo ""
  echo "/favicon.svg"
  echo "  Cache-Control: public, max-age=86400, stale-while-revalidate=604800"
  echo ""
  echo "/favicon.ico"
  echo "  Cache-Control: public, max-age=86400, stale-while-revalidate=604800"
  echo ""
  echo "/snapper_logo.png"
  echo "  Cache-Control: public, max-age=86400, stale-while-revalidate=604800"
  echo ""
  echo "/og-card.png"
  echo "  ! Cross-Origin-Resource-Policy"
  echo "  Cross-Origin-Resource-Policy: cross-origin"
  echo "  Cache-Control: public, max-age=86400, stale-while-revalidate=604800"
  echo ""
  echo "/apple-touch-icon.png"
  echo "  Cache-Control: public, max-age=86400, stale-while-revalidate=604800"
  echo ""
  echo "/antics-badge.svg"
  echo "  Cache-Control: public, max-age=86400, stale-while-revalidate=604800"
  for font in \
    atkinson-hyperlegible-next-400.woff2 \
    atkinson-hyperlegible-next-500.woff2 \
    atkinson-hyperlegible-next-600.woff2 \
    atkinson-hyperlegible-next-700.woff2 \
    atkinson-hyperlegible-next-800.woff2 \
    jetbrains-mono-400.woff2
  do
    echo ""
    echo "/fonts/${font}"
    echo "  Content-Type: font/woff2"
    echo "  Cache-Control: public, max-age=86400, stale-while-revalidate=604800"
  done
} > "$dist/_headers"

cat > "$dist/_routes.json" <<'EOF'
{
  "version": 1,
  "include": [
    "/",
    "/index.html",
    "/.well-known/*"
  ],
  "exclude": [
    "/.well-known/agent-skills/*",
    "/.well-known/api-catalog",
    "/.well-known/security.txt"
  ]
}
EOF

cat > "$dist/nginx.conf.snippet" <<EOF
# Point root at the directory that contains index.html.
add_header Content-Security-Policy "${csp}; frame-ancestors 'none'" always;
add_header Strict-Transport-Security "max-age=31536000; includeSubDomains" always;
add_header X-Content-Type-Options "nosniff" always;
add_header Referrer-Policy "no-referrer" always;
add_header X-Frame-Options "DENY" always;
add_header Cross-Origin-Resource-Policy "same-origin" always;
add_header Cross-Origin-Opener-Policy "same-origin" always;
add_header Permissions-Policy "interest-cohort=(), browsing-topics=()" always;

types {
    application/wasm wasm;
    font/woff2 woff2;
}
EOF

python3 - "$dist" <<'PY'
import hashlib, pathlib, sys
dist = pathlib.Path(sys.argv[1])
rows = []
for path in sorted(p for p in dist.rglob("*") if p.is_file()):
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    rows.append(f"{digest}  {path.relative_to(dist)}")
(dist / "SHA256SUMS").write_text("\n".join(rows) + "\n")
def size(name):
    return (dist / name).stat().st_size

default_names = [
    "index.html",
    "app.css",
    "app.js",
    "favicon.svg",
    "snapper_logo.png",
    "antics-badge.svg",
    "sw.js",
    "fonts/atkinson-hyperlegible-next-400.woff2",
    "fonts/atkinson-hyperlegible-next-500.woff2",
    "fonts/atkinson-hyperlegible-next-600.woff2",
    "fonts/atkinson-hyperlegible-next-700.woff2",
    "fonts/atkinson-hyperlegible-next-800.woff2",
    "fonts/jetbrains-mono-400.woff2",
    "snapper_fmt.js",
    "snapper_fmt_bg.wasm",
]
neural_names = [
    "snapper_neural.js",
    "snapper_neural_bg.wasm",
    "models/en.onnx",
]
print(f"wasm bytes: {size('snapper_fmt_bg.wasm')}")
print(f"glue bytes: {size('snapper_fmt.js')}")
print(f"neural wasm bytes: {size('snapper_neural_bg.wasm')}")
print(f"neural glue bytes: {size('snapper_neural.js')}")
print(f"en model bytes: {size('models/en.onnx')}")
print(f"app.js bytes: {size('app.js')}")
print(f"app.css bytes: {size('app.css')}")
font_names = [name for name in default_names if name.endswith(".woff2")]
print("font bytes:", sum(size(name) for name in font_names))
print("default first load bytes:", sum(size(name) for name in default_names))
print("neural extra bytes:", sum(size(name) for name in neural_names))
PY

# Scripts, styles, worker, and snippets must contain zero external URLs.
# Headers and nginx config may only name https://antics-api.turtletech.us in CSP.
# In index.html, only explicit navigation backlinks, canonical/social/JSON-LD metadata,
# the Antics script, and CSP are permitted.
if grep -R -n -E 'https?://' "$dist" \
  --include='*.js' --include='*.css' --include='*.svg' \
  | grep -v 'xmlns="http://www.w3.org/2000/svg"'; then
  echo "dist asset contains a URL" >&2
  exit 1
fi
for hdr_file in "$dist/_headers" "$dist/nginx.conf.snippet"; do
  if sed 's|https://antics-api\.turtletech\.us||g' "$hdr_file" | grep -n -E 'https?://'; then
    echo "unexpected URL in $hdr_file" >&2
    exit 1
  fi
done
python3 - "$dist" <<'PY'
import pathlib, re, sys
dist = pathlib.Path(sys.argv[1])
html = (dist / "index.html").read_text(encoding="utf-8")
allowed_hrefs = {
    "https://app.snapper.turtletech.us/",
    "https://snapper.turtletech.us/",
    "https://snapper.turtletech.us/docs/",
    "https://turtletech.us/",
    "https://antics.turtletech.us/",
    "https://github.com/TurtleTech-ehf/snapper",
}
allowed_meta_urls = {
    "https://app.snapper.turtletech.us/",
    "https://app.snapper.turtletech.us/og-card.png",
}
allowed_jsonld_urls = {
    "https://schema.org",
    "https://app.snapper.turtletech.us/",
    "https://app.snapper.turtletech.us/og-card.png",
    "https://snapper.turtletech.us/",
    "https://turtletech.us/",
}
jsonld_match = re.search(
    r'<script type="application/ld\+json">([\s\S]*?)</script>', html
)
jsonld_span = jsonld_match.span() if jsonld_match else (-1, -1)
for m in re.finditer(r'https?://[^\s"\'<>;]+', html):
    url = m.group(0)
    prefix = html[max(0, m.start() - 9):m.start()]
    if jsonld_span[0] <= m.start() < jsonld_span[1] and url in allowed_jsonld_urls:
        continue
    if url in allowed_hrefs and prefix.endswith('href="'):
        continue
    if url in allowed_meta_urls and prefix.endswith('content="'):
        continue
    if url == "https://antics-api.turtletech.us/antics.js" and prefix.endswith('src="'):
        continue
    if url == "https://antics-api.turtletech.us":
        continue
    print(f"disallowed URL in index.html: {url}", file=sys.stderr)
    sys.exit(1)

allowed_meta_files = {
    "robots.txt": {"https://app.snapper.turtletech.us/sitemap.xml"},
    "sitemap.xml": {
        "http://www.sitemaps.org/schemas/sitemap/0.9",
        "https://app.snapper.turtletech.us/",
    },
    "llms.txt": {
        "https://app.snapper.turtletech.us/",
        "https://snapper.turtletech.us/",
        "https://snapper.turtletech.us/docs/",
        "https://github.com/TurtleTech-ehf/snapper",
    },
}
for name, urls in allowed_meta_files.items():
    text = (dist / name).read_text(encoding="utf-8")
    for m in re.finditer(r'https?://[^\s"\'<>;]+', text):
        if m.group(0) not in urls:
            print(f"disallowed URL in {name}: {m.group(0)}", file=sys.stderr)
            sys.exit(1)
PY
