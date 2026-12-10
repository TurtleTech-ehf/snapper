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

wasm-pack build \
  --target web \
  --out-dir "$web/pkg" \
  --out-name snapper_fmt \
  -- \
  --locked \
  --no-default-features \
  --features wasm

if command -v wasm-opt >/dev/null 2>&1; then
  wasm-opt -Oz --all-features "$web/pkg/snapper_fmt_bg.wasm" -o "$web/pkg/snapper_fmt_bg.wasm"
fi

dist="$web/dist"
rm -rf "$dist"
mkdir -p "$dist"

csp="$(tr -d '\n' < "$web/csp.txt")"
sed "s|__CSP__|${csp}|g" "$web/src/index.html" > "$dist/index.html"

cp "$web/src/app.js" "$web/src/app.css" "$web/src/sw.js" "$web/src/favicon.svg" "$dist/"
cp "$web/pkg/snapper_fmt.js" "$web/pkg/snapper_fmt_bg.wasm" "$dist/"

if [[ -d "$web/pkg/snippets" ]]; then
  mkdir -p "$dist/snippets"
  cp -a "$web/pkg/snippets/." "$dist/snippets/"
fi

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
  echo "/app.js"
  echo "  Cache-Control: public, max-age=3600, stale-while-revalidate=86400"
  echo ""
  echo "/app.css"
  echo "  Cache-Control: public, max-age=3600, stale-while-revalidate=86400"
  echo ""
  echo "/favicon.svg"
  echo "  Cache-Control: public, max-age=86400, stale-while-revalidate=604800"
} > "$dist/_headers"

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
print(f"wasm bytes: {(dist / 'snapper_fmt_bg.wasm').stat().st_size}")
print(f"glue bytes: {(dist / 'snapper_fmt.js').stat().st_size}")
print(f"app.js bytes: {(dist / 'app.js').stat().st_size}")
print(f"app.css bytes: {(dist / 'app.css').stat().st_size}")
PY

# The favicon's xmlns is an XML namespace, not a request.
if grep -R -n -E 'https?://' "$dist" \
  --include='*.js' --include='*.html' --include='*.css' --include='*.svg' \
  --include='*.txt' --include='_headers' --include='*.snippet' \
  | grep -v 'xmlns="http://www.w3.org/2000/svg"'; then
  echo "dist contains a URL" >&2
  exit 1
fi
