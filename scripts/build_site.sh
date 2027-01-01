#!/usr/bin/env bash
# Build the SvelteKit landing page into site-svelte/build/.
#
# The page imports the shared @turtletech/ui package from source. That
# package lives in a sibling checkout: ../ttech-ui by default, or the
# directory named by TTECH_UI_DIR (CI checks it out inside the workspace).
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ui_dir="${TTECH_UI_DIR:-$repo_root/../ttech-ui}"
if [[ ! -f "$ui_dir/package.json" ]]; then
  for candidate in \
    "$repo_root/../../../Git/Github/TurtleTech-ehf/ttech-ui" \
    "$HOME/Git/Github/TurtleTech-ehf/ttech-ui"; do
    if [[ -f "$candidate/package.json" ]]; then
      ui_dir="$candidate"
      break
    fi
  done
fi
if [[ ! -f "$ui_dir/package.json" ]]; then
  printf 'ttech-ui checkout not found at %s (set TTECH_UI_DIR)\n' "$ui_dir" >&2
  exit 1
fi
ui_dir="$(cd "$ui_dir" && pwd)"

cd "$repo_root/site-svelte"
node -e '
  const fs = require("node:fs");
  const uiVersion = JSON.parse(fs.readFileSync(process.argv[1], "utf8")).version;
  const lockVersion = JSON.parse(fs.readFileSync("package-lock.json", "utf8"))
    .packages["../../ttech-ui"].version;
  if (uiVersion !== lockVersion) {
    console.error(`ttech-ui version ${uiVersion} does not match site-svelte/package-lock.json (${lockVersion})`);
    process.exit(1);
  }
' "$ui_dir/package.json"
npm ci --legacy-peer-deps --no-audit --no-fund
mkdir -p node_modules/@turtletech
rm -rf node_modules/@turtletech/ui
ln -s "$ui_dir" node_modules/@turtletech/ui
npm --prefix "$ui_dir" ci --legacy-peer-deps --no-audit --no-fund
npm --prefix "$ui_dir" run build:svelte
npm run build

for required in index.html 404.html robots.txt sitemap.xml llms.txt og-card.png; do
  if [[ ! -s "build/$required" ]]; then
    printf 'landing build is missing %s\n' "$required" >&2
    exit 1
  fi
done
