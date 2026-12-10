#!/usr/bin/env bash
# Download the nnsplit ONNX models the CLI loads, and check their sha256 sums.
# The files are written to web/models/, which is gitignored.
set -euo pipefail

web="$(cd "$(dirname "$0")" && pwd)"
dest="$web/models"
pins="$web/model-pins.txt"
base="https://raw.githubusercontent.com/bminixhofer/nnsplit/12d648ff9d48224c42b9e62400b934f042f77160/models"
mkdir -p "$dest"

while IFS= read -r line || [[ -n "$line" ]]; do
  case "$line" in
    ""|"#"*) continue ;;
  esac
  lang="${line%% *}"
  hash="${line#* }"
  out="$dest/${lang}.onnx"
  url="${base}/${lang}/model.onnx"
  if [[ -f "$out" ]] && echo "${hash}  ${out}" | sha256sum -c --status; then
    continue
  fi
  tmp="${out}.partial"
  curl -fsSL --retry 3 --retry-delay 2 -o "$tmp" "$url"
  echo "${hash}  ${tmp}" | sha256sum -c --status
  mv "$tmp" "$out"
done < "$pins"
