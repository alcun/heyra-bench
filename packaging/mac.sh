#!/bin/zsh
# Build and sign "Heyra Bench.app" (Apple Silicon).
set -e
cd "$(dirname "$0")/.."
cargo build --release --locked -p heyra-bench-app
APP="target/Heyra Bench.app"
VERSION=$(awk -F'"' '/^version/ {print $2; exit}' Cargo.toml)
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/heyra-bench-app "$APP/Contents/MacOS/heyra-bench"
cp LICENSE NOTICE app/assets/fonts/OFL-*.txt "$APP/Contents/Resources/"
ICONS=$(mktemp -d)/bench.iconset
mkdir -p "$ICONS"
for s in 16 32 128 256; do
  sips -s format png -z $s $s app/assets/bench.ico --out "$ICONS/icon_${s}x${s}.png" >/dev/null
done
iconutil -c icns "$ICONS" -o "$APP/Contents/Resources/AppIcon.icns"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Heyra Bench</string>
  <key>CFBundleIdentifier</key><string>dev.alcun.heyra-bench</string>
  <key>CFBundleExecutable</key><string>heyra-bench</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>Heyra Bench records you reading, to test speech models on your voice. Recordings stay on this Mac.</string>
</dict></plist>
PLIST
IDENTITY="${HEYRA_SIGN:-Developer ID Application}"
TIMESTAMP=$([[ "$IDENTITY" == Developer\ ID* ]] && echo --timestamp || echo --timestamp=none)
codesign --force --options runtime --entitlements packaging/mac.entitlements $TIMESTAMP --sign "$IDENTITY" "$APP"
echo "Built $APP"
