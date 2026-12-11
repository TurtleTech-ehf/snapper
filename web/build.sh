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

cp "$web/src/app.js" "$web/src/app.css" "$web/src/sw.js" "$web/src/favicon.svg" "$dist/"
cp "$root/site-svelte/static/apple-touch-icon.png" "$dist/snapper_logo.png"
cp "$root/site-svelte/static/favicon.ico" "$dist/favicon.ico"
mkdir -p "$dist/fonts"
cp "$web/.font-build/"* "$dist/fonts/"
cp "$web/pkg/snapper_fmt.js" "$web/pkg/snapper_fmt_bg.wasm" "$dist/"
cp "$web/pkg-neural/snapper_neural.js" "$web/pkg-neural/snapper_neural_bg.wasm" "$dist/"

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

# Scripts, styles, worker, headers, and snippets must contain zero external URLs.
# In index.html, only explicit navigation backlinks (href=) to Snapper / TurtleTech / GitHub are permitted.
if grep -R -n -E 'https?://' "$dist" \
  --include='*.js' --include='*.css' --include='*.svg' \
  --include='*.txt' --include='_headers' --include='*.snippet' \
  | grep -v 'xmlns="http://www.w3.org/2000/svg"' \
  | grep -v 'OFL.txt:'; then
  echo "dist asset contains a URL" >&2
  exit 1
fi
python3 - "$dist/index.html" <<'PY'
import re, sys
html = open(sys.argv[1], encoding="utf-8").read()
allowed = {
    "https://snapper.turtletech.us/",
    "https://snapper.turtletech.us/docs/",
    "https://turtletech.us/",
    "https://github.com/TurtleTech-ehf/snapper",
}
for m in re.finditer(r'https?://[^\s"\'<>]+', html):
    url = m.group(0)
    prefix = html[max(0, m.start() - 6):m.start()]
    if url not in allowed or not prefix.endswith('href="'):
        print(f"disallowed URL in index.html: {url}", file=sys.stderr)
        sys.exit(1)
PY
