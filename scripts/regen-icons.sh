#!/usr/bin/env bash
# Regenerate the raster app/tray icons from the single PNG source
# (src-tauri/icons/icon.png, itself rendered from icons/app-icon.svg).
# Requires ImageMagick v7 (`magick`); the macOS template tray icons are
# derived with plain node (scripts/make-tray-template.mjs).
set -euo pipefail
cd "$(dirname "$0")/.."

command -v magick >/dev/null || { echo "regen-icons: ImageMagick v7 (\`magick\`) is required" >&2; exit 1; }

SRC="src-tauri/icons/icon.png"
OUT="src-tauri/icons"

# PNG sizes used across platforms (Windows store logos, Linux, Android/iOS
# legacy template sizes still shipped in the repo).
for size in 32 64 128 256 512; do
  magick "$SRC" -resize "${size}x${size}" "$OUT/${size}x${size}.png"
done
# Windows .ico (multi-resolution) and macOS .icns.
magick "$SRC" -define icon:auto-resize=256,128,64,32,24,16 "$OUT/icon.ico"
magick "$SRC" -define icns:resize=512,256,128,32,16 "$OUT/icon.icns" 2>/dev/null || \
  echo "regen-icons: could not write .icns (ImageMagick build without icns delegate?); keeping the existing icon.icns" >&2

# Tray icon = 128px render; unread = same + a red badge dot (top-right).
magick "$OUT/128x128.png" "$OUT/tray.png"
magick "$OUT/tray.png" -fill '#EA4335' -stroke white -strokewidth 3 \
  -draw 'circle 99,29 99,9' "$OUT/tray-unread.png"

# macOS menu bar wants a monochrome template image instead of the colour mark.
node scripts/make-tray-template.mjs

echo "Icons regenerated from $SRC"
