#!/bin/bash
# Renders the built-in mark's picture files from their SVG sources with headless Chrome:
#   page/img/mark-192.png, mark-512.png (from mark.svg, transparent corners)
#   page/img/mark-maskable-512.png (from mark-maskable.svg, full bleed)
#   mac/icons/mark-icon.png (512, the Dock icon) and mac/icons/mark-tray.png (44, the menu bar)
# Run it after changing an SVG; the PNGs are committed. Nothing else on the Mac changes.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
chrome="${CHROME:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
work="$(mktemp -d)"
trap 'pkill -f "$work/profile" 2>/dev/null; rm -rf "$work"' EXIT

render() { # <svg> <size> <out.png>
  local svg="$1" size="$2" out="$3"
  cat > "$work/page.html" <<HTML
<!doctype html><html><head><style>html,body{margin:0;background:transparent}img{display:block;width:${size}px;height:${size}px}</style></head>
<body><img src="file://$svg"></body></html>
HTML
  rm -f "$out"
  # Chrome writes the screenshot but does not always exit after it: wait for the file (at most
  # 30 s), then stop it.
  "$chrome" --headless=new --disable-gpu --hide-scrollbars --no-first-run \
    --user-data-dir="$work/profile" --allow-file-access-from-files \
    --default-background-color=00000000 --force-device-scale-factor=1 \
    --window-size="$size,$size" --screenshot="$out.tmp.png" "file://$work/page.html" >/dev/null 2>&1 &
  local pid=$! i=0
  until [ -s "$out.tmp.png" ] || [ $i -ge 60 ]; do sleep 0.5; i=$((i + 1)); done
  sleep 0.5
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  [ -s "$out.tmp.png" ] || { echo "render failed: $out" >&2; exit 1; }
  mv "$out.tmp.png" "$out"
  echo "$out"
}

render "$here/page/img/mark.svg" 192 "$here/page/img/mark-192.png"
render "$here/page/img/mark.svg" 512 "$here/page/img/mark-512.png"
render "$here/page/img/mark-maskable.svg" 512 "$here/page/img/mark-maskable-512.png"
render "$here/page/img/mark.svg" 512 "$here/mac/icons/mark-icon.png"
render "$here/page/img/mark.svg" 44 "$here/mac/icons/mark-tray.png"
