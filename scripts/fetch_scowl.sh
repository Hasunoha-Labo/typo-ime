#!/usr/bin/env bash
# Fetch SCOWL's en_US speller dictionary into data/scowl (not committed).
set -euo pipefail

VERSION="2026.02.25"
ZIP_SHA256="ac8e73310e951d88c52c2cf2ba54ceaca34f8486a81630ac8a75dc5f931179f9"
URL="https://github.com/en-wl/wordlist/releases/download/rel-$VERSION/hunspell-en_US-$VERSION.zip"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="$ROOT/data/scowl"

if [[ -f "$DEST/.sha256" && "$(cat "$DEST/.sha256")" == "$ZIP_SHA256" ]]; then
  echo "SCOWL already at $VERSION"
  exit 0
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
curl --fail --silent --show-error --location --output "$tmp/scowl.zip" "$URL"
if command -v sha256sum > /dev/null; then
  got="$(sha256sum "$tmp/scowl.zip" | cut -d' ' -f1)"
else
  got="$(shasum -a 256 "$tmp/scowl.zip" | cut -d' ' -f1)"
fi
if [[ "$got" != "$ZIP_SHA256" ]]; then
  echo "SCOWL zip has SHA-256 $got, not the pinned $ZIP_SHA256" >&2
  exit 1
fi
unzip -q "$tmp/scowl.zip" en_US.dic en_US.aff README_en_US.txt -d "$tmp/out"
mkdir -p "$DEST"
cp "$tmp"/out/en_US.dic "$tmp"/out/en_US.aff "$tmp"/out/README_en_US.txt "$DEST"/
echo "$ZIP_SHA256" > "$DEST/.sha256"
echo "SCOWL $VERSION written to $DEST"
