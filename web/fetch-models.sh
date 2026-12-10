#!/usr/bin/env bash
# Download the nnsplit ONNX models the CLI loads, and check their sha256 sums.
# The files are written to web/models/, which is gitignored.
set -euo pipefail

web="$(cd "$(dirname "$0")" && pwd)"
dest="$web/models"
pins="$web/model-pins.txt"
base="https://raw.githubusercontent.com/bminixhofer/nnsplit/12d648ff9d48224c42b9e62400b934f042f77160/models"
mkdir -p "$dest"

if command -v sha256sum >/dev/null 2>&1; then
  check_sha256() {
    echo "$1  $2" | sha256sum -c --status
  }
elif command -v shasum >/dev/null 2>&1; then
  check_sha256() {
    echo "$1  $2" | shasum -a 256 -c --status
  }
else
  echo "sha256sum or shasum is required to verify model hashes." >&2
  exit 1
fi

while IFS= read -r line || [[ -n "$line" ]]; do
  case "$line" in
    ""|"#"*) continue ;;
  esac
  lang="${line%% *}"
  hash="${line#* }"
  out="$dest/${lang}.onnx"
  url="${base}/${lang}/model.onnx"
  if [[ -f "$out" ]] && check_sha256 "$hash" "$out"; then
    continue
  fi
  tmp="${out}.partial"
  curl -fsSL --retry 3 --retry-delay 2 -o "$tmp" "$url"
  if ! check_sha256 "$hash" "$tmp"; then
    rm -f "$tmp"
    echo "sha256 mismatch for ${lang}.onnx" >&2
    exit 1
  fi
  mv "$tmp" "$out"
done < "$pins"
