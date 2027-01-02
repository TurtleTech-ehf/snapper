#!/usr/bin/env bash
# Download the pinned font sources, check their sha256 sums, and subset them.
# The sources land in web/.font-cache/. The woff2 files and OFL texts land in
# web/.font-build/. Both directories are gitignored. build.sh copies the build
# directory into web/dist/fonts/.
set -euo pipefail

web="$(cd "$(dirname "$0")" && pwd)"
cache="$web/.font-cache"
build="$web/.font-build"
pins="$web/fonts-pins.txt"
mkdir -p "$cache"

if command -v sha256sum >/dev/null 2>&1; then
  check_sha256() {
    echo "$1  $2" | sha256sum -c --status
  }
elif command -v shasum >/dev/null 2>&1; then
  check_sha256() {
    echo "$1  $2" | shasum -a 256 -c --status
  }
else
  echo "sha256sum or shasum is required to verify font hashes." >&2
  exit 1
fi

subset_cmd=(python3)
if ! python3 -c 'import fontTools, brotli; assert fontTools.__version__ == "4.61.0"' >/dev/null 2>&1; then
  if command -v uv >/dev/null 2>&1; then
    subset_cmd=(uv run --no-project --with 'fonttools==4.61.0' --with 'brotli==1.1.0' python)
  else
    python3 -m pip install --disable-pip-version-check --user --break-system-packages \
      'fonttools==4.61.0' 'brotli==1.1.0'
  fi
fi

while IFS= read -r line || [[ -n "$line" ]]; do
  case "$line" in
    ""|"#"*) continue ;;
  esac
  id="${line%% *}"
  rest="${line#* }"
  rest="${rest#* }"
  url="${rest%% *}"
  hash="${rest#* }"
  out="$cache/$id"
  if [[ -f "$out" ]] && check_sha256 "$hash" "$out"; then
    continue
  fi
  tmp="${out}.partial"
  curl -fsSL --retry 3 --retry-delay 2 -o "$tmp" "$url"
  if ! check_sha256 "$hash" "$tmp"; then
    rm -f "$tmp"
    echo "sha256 mismatch for ${id}" >&2
    exit 1
  fi
  mv "$tmp" "$out"
done < "$pins"

export PYTHONDONTWRITEBYTECODE=1
"${subset_cmd[@]}" "$web/subset-fonts.py" "$cache" "$build"
