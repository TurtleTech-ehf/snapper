#!/usr/bin/env bash
# Assemble the SvelteKit landing page and multilingual Sphinx docs into dist/
# and verify every required output before Cloudflare Pages deployment.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
site_dir="$repo_root/site-svelte/build"
docs_dir="$repo_root/docs/build"
dist_dir="$repo_root/dist"

if [[ ! -d "$site_dir" ]]; then
  printf 'missing landing page build at %s (run site-build first)\n' "$site_dir" >&2
  exit 1
fi
if [[ ! -d "$docs_dir" ]]; then
  printf 'missing Sphinx docs build at %s (run docbld first)\n' "$docs_dir" >&2
  exit 1
fi

rm -rf "$dist_dir"
mkdir -p "$dist_dir"
cp -r "$site_dir/." "$dist_dir/"
cp -r "$docs_dir" "$dist_dir/docs"
find "$dist_dir/docs" -name '.doctrees' -type d -prune -exec rm -rf {} +
find "$dist_dir/docs" -name '.buildinfo' -type f -delete

(
  cargo_bin="${CARGO_HOME:-$HOME/.cargo}/bin"
  if [[ -d "$cargo_bin" ]]; then
    export PATH="$cargo_bin:$PATH"
  fi
  if ! command -v wasm-pack >/dev/null 2>&1; then
    printf 'wasm-pack is required to bundle snapper_fmt.js beside sembr.js\n' >&2
    exit 1
  fi
  export CARGO_TARGET_DIR="${SNAPPER_WASM_TARGET_DIR:-$repo_root/web/.wasm-target}"
  cd "$repo_root"
  wasm-pack build \
    --target web \
    --out-dir "$repo_root/web/pkg" \
    --out-name snapper_fmt \
    -- \
    --locked \
    --no-default-features \
    --features wasm
)
cp "$repo_root/web/pkg/snapper_fmt.js" "$repo_root/web/pkg/snapper_fmt_bg.wasm" "$dist_dir/"

# Supply an installable copy even for sites that do not use a registry.
sembr_manifest="$repo_root/packages/sembr/package.json"
sembr_archive="$(node -p 'const p=require(process.argv[1]); `${p.name.replace(/^@/,"").replaceAll("/","-")}-${p.version}.tgz`' "$sembr_manifest")"
sembr_version="$(node -p 'require(process.argv[1]).version' "$sembr_manifest")"
(
  cd "$repo_root/packages/sembr"
  npm pack --pack-destination "$dist_dir"
)
reader_archive="$dist_dir/$sembr_archive"
tar -xOf "$reader_archive" package/sembr.js | cmp - "$dist_dir/sembr.js"
# Pages outside this repository still request the first published archive.
if [[ "$sembr_version" != "0.1.0" ]]; then
  printf '/turtletech-sembr-0.1.0.tgz /%s 301\n' "$sembr_archive" >> "$dist_dir/_redirects"
fi

required_files=(
  index.html
  404.html
  _headers
  _redirects
  _routes.json
  sembr.js
  snapper_fmt.js
  snapper_fmt_bg.wasm
  "$sembr_archive"
  community/index.html
  community/sites/index.html
  snapper-badge.svg
  antics-badge.svg
  ookcite-badge.svg
  ridley-badge.svg
  robots.txt
  sitemap.xml
  llms.txt
  llms-full.txt
  .well-known/agent-skills/index.json
  .well-known/agent-skills/snapper/SKILL.md
  .well-known/api-catalog
  .well-known/security.txt
  js/theme-init.js
  js/webmcp.js
  og-card.png
  snapper_logo.png
  docs/index.html
  docs/is/index.html
  docs/pl/index.html
  docs/sitemap.xml
  docs/robots.txt
  docs/llms.txt
)

for rel in "${required_files[@]}"; do
  if [[ ! -s "$dist_dir/$rel" ]]; then
    printf 'assembled site is missing %s\n' "$rel" >&2
    exit 1
  fi
done

if ! grep -Fq 'play.google.com/store/apps/details?id=us.turtletech.snapper' "$dist_dir/index.html"; then
  printf 'assembled index.html is missing the Google Play Android app link\n' >&2
  exit 1
fi
if ! grep -Fq 'marketplace.visualstudio.com/items?itemName=TurtleTech.snapper' "$dist_dir/index.html"; then
  printf 'assembled index.html is missing the VS Code Marketplace link\n' >&2
  exit 1
fi
if ! grep -Fq 'This page does not exist.' "$dist_dir/404.html"; then
  printf 'assembled 404.html does not carry the custom not-found page\n' >&2
  exit 1
fi

printf 'assembled and verified dist/ (%d required artifacts)\n' "${#required_files[@]}"
