#!/bin/zsh
# The Mac download, target/package/HeyraBench.dmg: built, signed, notarized and stapled.
# Publishes nothing. Needs notarytool credentials saved as "heyra".
set -e
cd "$(dirname "$0")/.."
./packaging/mac.sh
APP="target/Heyra Bench.app" DMG=target/package/HeyraBench.dmg
OUT=$(mktemp -d)
mkdir -p target/package "$OUT/dmg"
notarize() {
  xcrun notarytool submit "$1" --keychain-profile heyra --wait | tee "$OUT/notary.txt"
  grep -q "status: Accepted" "$OUT/notary.txt" || { echo "Apple didn't accept $1"; exit 1; }
}
ditto -c -k --keepParent "$APP" "$OUT/app.zip"
notarize "$OUT/app.zip"
xcrun stapler staple "$APP"
ditto "$APP" "$OUT/dmg/Heyra Bench.app"
ln -s /Applications "$OUT/dmg/Applications"
hdiutil create -volname "Heyra Bench" -srcfolder "$OUT/dmg" -fs HFS+ -format UDZO -ov "$DMG"
codesign --force --timestamp --sign "Developer ID Application" "$DMG"
notarize "$DMG"
xcrun stapler staple "$DMG"
spctl --assess --type execute -v "$APP"
echo "Ready: $DMG"
