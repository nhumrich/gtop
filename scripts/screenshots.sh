#!/bin/sh
# Makes assets/*.png from the fake demo data. Needs rsvg-convert and python3 with Pillow.
set -eu
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
OTOP_SHOTS=$tmp cargo test --locked --release readme_screenshots -- --ignored
for svg in "$tmp"/*.svg; do
    name=$(basename "$svg" .svg)
    rsvg-convert "$svg" -o "$tmp/$name.png"
    # 256 colours keep each file near 200 KB, and the text stays sharp.
    python3 -I -c '
import sys
from PIL import Image
Image.open(sys.argv[1]).convert("RGB").quantize(256, method=Image.Quantize.MAXCOVERAGE, dither=Image.Dither.NONE).save(sys.argv[2], optimize=True)
' "$tmp/$name.png" "assets/$name.png"
done
