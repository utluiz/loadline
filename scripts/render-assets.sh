#!/usr/bin/env bash
# Renders PNG versions of the pictures in docs/assets, for the places that do
# not take SVG.
#
#   scripts/render-assets.sh          # docs/assets/social-preview.png and logo.png
#   scripts/render-assets.sh --all    # also every screenshot, into dist/assets/
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

# 1280 x 640 is what GitHub asks of a social preview.
resvg --width 1280 --height 640 docs/assets/social-preview.svg docs/assets/social-preview.png
resvg --width 512 --height 512 docs/assets/logo.svg docs/assets/logo.png
echo "docs/assets/social-preview.png docs/assets/logo.png"

if [ "${1:-}" = --all ]; then
  mkdir -p dist/assets
  for svg in docs/assets/*.svg; do
    name="$(basename "$svg" .svg)"
    case "$name" in social-preview | logo) continue ;; esac
    # Twice the size, for sharp text on dense screens.
    resvg --zoom 2 "$svg" "dist/assets/$name.png"
    echo "dist/assets/$name.png"
  done
fi
