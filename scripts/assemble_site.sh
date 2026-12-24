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

# Supply an installable copy even for sites that do not use a registry.
(
  cd "$repo_root/packages/sembr"
  npm pack --pack-destination "$dist_dir"
)
reader_archive="$dist_dir/turtletech-sembr-0.1.0.tgz"
tar -xOf "$reader_archive" package/sembr.js | cmp - "$dist_dir/sembr.js"

required_files=(
  index.html
  404.html
  _headers
  sembr.js
  turtletech-sembr-0.1.0.tgz
  community/index.html
  community/sites/index.html
  snapper-badge.svg
  antics-badge.svg
  ookcite-badge.svg
  ridley-badge.svg
  robots.txt
  sitemap.xml
  llms.txt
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
