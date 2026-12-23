#!/usr/bin/env bash
# Write one version into every file that pins it. check_release_ready.sh looks
# at the same places before a tag.
#
# In the lockfiles only snapper's own entries change. Every dependency keeps the
# version the tests ran with.
#
# Usage:
#   scripts/set-version.sh X.Y.Z
set -euo pipefail

if [[ $# -ne 1 || ! "${1#v}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  printf 'usage: %s X.Y.Z\n' "$0" >&2
  exit 1
fi
cd "$(dirname "${BASH_SOURCE[0]}")/.."

python3 -B - "${1#v}" <<'PY'
import pathlib
import re
import subprocess
import sys

version = sys.argv[1]

NUMBER = r"\d+\.\d+\.\d+"
MANIFEST = r'^  "version": "'
LOCKED = r'"name": "(?:@snapper/wasm|obsidian-snapper|word-snapper)",\n *"version": "'
HOOK = r"repo: https://github\.com/TurtleTech-ehf/snapper\b.*\n.*\brev: v"
ACTION = r"uses: TurtleTech-ehf/snapper@v"
DOWNLOAD = r"TurtleTech-ehf/snapper/releases/(?:tag|download)/v"

# What stands in front of the version, and how often it does.
places = {
    "Cargo.toml": (r'^\[package\]\n(?:[^\[\n].*\n)*?version = "', 1),
    "Cargo.lock": (r'^name = "snapper-fmt"\nversion = "', 1),
    "conda/recipe.yaml": (r'^  version: "', 1),
    "docs/source/conf.py": (r'^release = "', 1),
    "npm/package.json": (MANIFEST, 1),
    "packages/snapper-wasm/package.json": (MANIFEST, 1),
    "packages/snapper-wasm/package-lock.json": (LOCKED, 2),
    "editors/obsidian/manifest.json": (MANIFEST, 1),
    "editors/obsidian/package.json": (MANIFEST, 1),
    "editors/obsidian/package-lock.json": (LOCKED, 3),
    "editors/vscode/package.json": (MANIFEST, 1),
    "editors/vscode/README.md": (r"CLI \*\*", 1),
    "editors/word/package.json": (MANIFEST, 1),
    "editors/word/package-lock.json": (LOCKED, 3),
    "editors/word/manifest.xml": (r"<Version>", 1),
    "editors/word/README.md": (r"(?:Version:\*\* |requires snapper \*\*)", 2),
    "editors/word/src/taskpane/taskpane.html": (r"for Word \(v", 1),
    "site-svelte/src/app.html": (r'"softwareVersion": "', 1),
    "site-svelte/src/routes/+page.svelte": (HOOK, 1),
}

texts = {}
errors = []


def pin(file, before, times=None):
    path = pathlib.Path(file)
    text = texts.get(path) or path.read_text(encoding="utf-8")
    text, hits = re.subn(f"({before}){NUMBER}", rf"\g<1>{version}", text, flags=re.M)
    if times is not None and hits != times:
        errors.append(f"{file}: {hits} places found, {times} expected")
    if hits:
        texts[path] = text


for file, (before, times) in places.items():
    pin(file, before, times)

listed = subprocess.run(
    ["git", "ls-files", "-z", "--", "*.md", "*.org", ":!CHANGELOG.md"],
    capture_output=True,
    check=True,
    text=True,
).stdout
for file in filter(None, listed.split("\0")):
    for before in (HOOK, ACTION, DOWNLOAD):
        pin(file, before)

if errors:
    sys.exit("nothing written\n" + "\n".join(errors))
for path, text in texts.items():
    path.write_text(text, encoding="utf-8")
print(f"{version} written to {len(texts)} files")
PY
