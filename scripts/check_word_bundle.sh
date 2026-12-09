#!/usr/bin/env bash
# Artifact-size and integrity contract for the Snapper Word add-in.
#
# Enforces named budgets for the 32-pixel icon, JS entrypoints, and intentional
# WASM payload without suppressing webpack performance warnings.
#
# Usage:
#   scripts/check_word_bundle.sh               # check source + webpack dist/
#   scripts/check_word_bundle.sh --source-only # check source icon + webpack config only
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
word_dir="$repo_root/editors/word"
dist_dir="$word_dir/dist"

# Named artifact budgets (bytes). Override only for measurement experiments.
WORD_ICON_32_MAX_BYTES="${WORD_ICON_32_MAX_BYTES:-8192}"
WORD_ICON_32_WIDTH="${WORD_ICON_32_WIDTH:-32}"
WORD_ICON_32_HEIGHT="${WORD_ICON_32_HEIGHT:-32}"
# Intentional WASM budget for the Rust/wasm-pack formatting engine
# (wasm-opt = false; measured ~1.69 MiB / 1,773,600 bytes on wasm32-unknown-unknown).
WORD_WASM_MAX_BYTES="${WORD_WASM_MAX_BYTES:-2097152}"
WORD_JS_MAX_BYTES="${WORD_JS_MAX_BYTES:-65536}"

mode="full"
if [[ "${1:-}" == "--source-only" ]]; then
  mode="source-only"
fi

failed=0
fail() {
  printf 'word bundle contract failed: %s\n' "$1" >&2
  failed=1
}

check_png_icon() {
  local path="$1"
  if [[ ! -s "$path" ]]; then
    fail "icon missing or empty: $path"
    return
  fi
  local size
  size="$(wc -c < "$path" | tr -d '[:space:]')"
  if (( size > WORD_ICON_32_MAX_BYTES )); then
    fail "$path is $size bytes (budget <= $WORD_ICON_32_MAX_BYTES bytes)"
  fi

  local dims
  if ! dims="$(python3 - "$path" <<'PY'
import struct, sys
with open(sys.argv[1], "rb") as f:
    header = f.read(24)
if len(header) < 24 or header[:8] != b"\x89PNG\r\n\x1a\n" or header[12:16] != b"IHDR":
    sys.exit(1)
w, h = struct.unpack(">II", header[16:24])
print(f"{w}x{h}")
PY
  )"; then
    fail "$path is not a valid PNG file"
    return
  fi

  local expected="${WORD_ICON_32_WIDTH}x${WORD_ICON_32_HEIGHT}"
  if [[ "$dims" != "$expected" ]]; then
    fail "$path has dimensions $dims (expected $expected)"
  else
    printf 'word icon ok: %s (%s, %s bytes <= %s)\n' "$path" "$dims" "$size" "$WORD_ICON_32_MAX_BYTES"
  fi
}

# Never hide webpack warnings to satisfy size checks.
if grep -Eq 'hints[[:space:]]*:[[:space:]]*false|performance[[:space:]]*:[[:space:]]*false' "$word_dir/webpack.config.js"; then
  fail "editors/word/webpack.config.js must not suppress webpack performance warnings"
fi

src_icon="$word_dir/assets/icon-32.png"
check_png_icon "$src_icon"

if [[ "$mode" == "source-only" ]]; then
  exit "$failed"
fi

for required in taskpane.html manifest.xml taskpane.js commands.js assets/icon-32.png; do
  if [[ ! -s "$dist_dir/$required" ]]; then
    fail "missing or empty Word build artifact: $dist_dir/$required"
  fi
done

dist_icon="$dist_dir/assets/icon-32.png"
if [[ -s "$dist_icon" ]]; then
  check_png_icon "$dist_icon"
  if ! cmp -s "$src_icon" "$dist_icon"; then
    fail "emitted $dist_icon does not match source $src_icon"
  fi
fi

for js in taskpane.js commands.js; do
  if [[ -s "$dist_dir/$js" ]]; then
    js_size="$(wc -c < "$dist_dir/$js" | tr -d '[:space:]')"
    if (( js_size > WORD_JS_MAX_BYTES )); then
      fail "$dist_dir/$js is $js_size bytes (budget <= $WORD_JS_MAX_BYTES bytes)"
    else
      printf 'word js ok: %s (%s bytes <= %s)\n' "$dist_dir/$js" "$js_size" "$WORD_JS_MAX_BYTES"
    fi
  fi
done

shopt -s nullglob
wasm_files=("$dist_dir"/*.wasm)
shopt -u nullglob
if (( ${#wasm_files[@]} == 0 )); then
  fail "no .wasm artifact emitted under $dist_dir"
else
  for wasm in "${wasm_files[@]}"; do
    wasm_size="$(wc -c < "$wasm" | tr -d '[:space:]')"
    if ! python3 - "$wasm" <<'PY'
import sys
with open(sys.argv[1], "rb") as f:
    if f.read(4) != b"\x00asm":
        sys.exit(1)
PY
    then
      fail "$wasm does not start with valid WebAssembly magic"
    fi
    if (( wasm_size > WORD_WASM_MAX_BYTES )); then
      fail "$wasm is $wasm_size bytes (intentional WASM budget <= $WORD_WASM_MAX_BYTES bytes)"
    else
      printf 'word wasm ok: %s (%s bytes <= %s intentional budget)\n' "$wasm" "$wasm_size" "$WORD_WASM_MAX_BYTES"
    fi
  done
fi

# Verify the WASM formatting engine actually runs against the built package.
if command -v node >/dev/null 2>&1 && [[ -s "$repo_root/packages/snapper-wasm/pkg/snapper_fmt_bg.wasm" ]]; then
  if ! node --input-type=module - "$repo_root/packages/snapper-wasm/pkg" <<'JS'
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const pkgDir = process.argv[2];
const mod = await import(pathToFileURL(path.join(pkgDir, "snapper_fmt.js")).href);
const bytes = fs.readFileSync(path.join(pkgDir, "snapper_fmt_bg.wasm"));
await mod.default({ module_or_path: bytes });
const cfg = new mod.WasmConfig();
const out = mod.formatText("Dr. Smith arrived. She opened the document.", cfg);
if (!out.includes("\n") || !out.includes("Dr. Smith")) {
  console.error("unexpected wasm smoke output:", JSON.stringify(out));
  process.exit(1);
}
console.log("word wasm smoke ok:", JSON.stringify(out));
JS
  then
    fail "WASM functionality smoke check failed"
  fi
fi

exit "$failed"
