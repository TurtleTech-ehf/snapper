#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
wasm-pack build --target web --out-dir packages/snapper-wasm/pkg --no-default-features --features wasm
(cd packages/snapper-wasm && npm ci && npm run build)
mkdir -p editors/word/assets
(cd editors/word && npm ci && npm run build)
bash scripts/check_word_bundle.sh
(cd editors/word && npm audit --audit-level=moderate)
(cd editors/obsidian && npm ci && npm run build)
(cd editors/obsidian && npm audit --audit-level=moderate)
bash scripts/check_obsidian_bundle.sh
echo "Ready: packages/snapper-wasm/pkg + editors/word/dist"
