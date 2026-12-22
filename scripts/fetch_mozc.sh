#!/usr/bin/env bash
# Fetch the Mozc OSS dictionary, romaji table and emoticon table into data/mozc (not committed).
set -euo pipefail

MOZC_COMMIT="${MOZC_COMMIT:-0136c35782536cb43d710575c311cd4185982738}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="$ROOT/data/mozc"
SRC="$ROOT/data/mozc-src"

if [[ -f "$DEST/.commit" && -f "$DEST/emoticon.tsv" && "$(cat "$DEST/.commit")" == "$MOZC_COMMIT" ]]; then
  echo "Mozc data already at $MOZC_COMMIT"
  exit 0
fi

rm -rf "$SRC"
git clone --quiet --filter=blob:none --no-checkout https://github.com/google/mozc.git "$SRC"
git -C "$SRC" sparse-checkout set --no-cone /LICENSE /src/data/dictionary_oss /src/data/preedit/romanji-hiragana.tsv /src/data/emoticon
git -C "$SRC" checkout --quiet "$MOZC_COMMIT"

mkdir -p "$DEST"
cp "$SRC"/src/data/dictionary_oss/dictionary0*.txt \
   "$SRC"/src/data/dictionary_oss/connection_single_column.txt \
   "$SRC"/src/data/dictionary_oss/id.def \
   "$SRC"/src/data/dictionary_oss/README.txt \
   "$SRC"/src/data/preedit/romanji-hiragana.tsv \
   "$DEST"/
cp "$SRC"/src/data/emoticon/emoticon.tsv "$DEST"/
cp "$SRC"/LICENSE "$DEST"/LICENSE.mozc
echo "$MOZC_COMMIT" > "$DEST/.commit"
rm -rf "$SRC"
echo "Mozc data written to $DEST"
