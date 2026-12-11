#!/bin/sh
# Builds the window app by hand, with no tauri-cli: the release binary, the bundle layout,
# Info.plist, the Dock icon (iconutil) and an ad hoc signature for this Mac only.
#
#   mac/build.sh [--name <app name>] [--icon <square PNG, 512 px or more>]
#       -> mac/build/<app name>.app
#
# The name and the Dock icon come from the settings file, through `mc config` (app_name and
# icon; with no icon set, the built-in mark, mac/icons/mark-icon.png). macOS reads them from
# the bundle even when the app is not running, so after changing either, run this again. The
# flags override the settings. MC_BIN names the mc binary (default: mc on PATH); MC_CONFIG
# works as for mc.
#
# Needs cargo on PATH (from the repo: mise exec -- mac/build.sh). Builds with -j 4 into
# mac/target, its own target dir.
set -eu

here="$(cd "$(dirname "$0")" && pwd)"
id="local.missioncontrol.window"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$here/Cargo.toml" | head -n 1)"

name=""
icon=""
while [ $# -gt 0 ]; do
    case "$1" in
        --name) name="$2"; shift 2 ;;
        --icon) icon="$2"; shift 2 ;;
        *) echo "mac/build.sh: unknown argument $1" >&2; exit 2 ;;
    esac
done

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# The settings, as mc reads them (a file with a mistake stops here, with mc's message).
mc="${MC_BIN:-mc}"
if ! "$mc" config >"$work/config.json"; then
    echo "mac/build.sh: \`$mc config\` failed (is mc installed? set MC_BIN to use another)" >&2
    exit 1
fi
setting() { # <field>: its value, or nothing when it is null
    plutil -extract "settings.$1.value" raw -o - "$work/config.json" 2>/dev/null || true
}
[ -n "$name" ] || name="$(setting app_name)"
[ -n "$icon" ] || icon="$(setting icon)"
[ -n "$icon" ] || icon="$here/icons/mark-icon.png"
case "$name" in
    ""|*/*|.*) echo "mac/build.sh: the app name \"$name\" cannot name a bundle" >&2; exit 1 ;;
esac
[ -f "$icon" ] || { echo "mac/build.sh: no icon at $icon" >&2; exit 1; }
app="$here/build/$name.app"
echo "mac/build.sh: $name, icon $icon"

cargo build --release -j 4 --manifest-path "$here/Cargo.toml"
# The test seam (MCW_TEST_CA, MCW_TEST_CONNECT), probe mode and its offscreen windows
# (MCW_PROBE_OFFSCREEN) are compiled into debug builds
# only: a release binary that names them is refused.
if strings "$here/target/release/mc-window" | grep -qE 'MCW_TEST_|MCW_PROBE_DIR|MCW_PROBE_OFFSCREEN'; then
    echo "the release binary contains the test seam (MCW_TEST_, MCW_PROBE_DIR or MCW_PROBE_OFFSCREEN)" >&2
    exit 1
fi

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$here/target/release/mc-window" "$app/Contents/MacOS/mc-window"

# The Dock icon, from the 512 px PNG (no 512@2x: the sources are 512 px or more, not 1024).
set_dir="$work/mc.iconset"
mkdir "$set_dir"
for s in 16 32 128 256 512; do
    sips -z "$s" "$s" "$icon" --out "$set_dir/icon_${s}x${s}.png" >/dev/null
done
for s in 16 32 128 256; do
    d=$((s * 2))
    sips -z "$d" "$d" "$icon" --out "$set_dir/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$set_dir" -o "$app/Contents/Resources/mc.icns"

# The name, escaped for the XML.
xname="$(printf '%s' "$name" | sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g')"
cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleExecutable</key><string>mc-window</string>
    <key>CFBundleIdentifier</key><string>$id</string>
    <key>CFBundleName</key><string>$xname</string>
    <key>CFBundleDisplayName</key><string>$xname</string>
    <key>CFBundleIconFile</key><string>mc</string>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>13.0</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF
plutil -lint "$app/Contents/Info.plist" >/dev/null

codesign --force --sign - --timestamp=none "$app"
codesign --verify --strict "$app"
echo "$app"
