#!/usr/bin/env bash
# tools/package/macos.sh <patina binary> <version> <out dir> — Patina.app in a .dmg.
#
# Signs with a Developer ID certificate and notarizes when the credentials are in the
# environment; without them the app is signed ad hoc, which runs after a right click > Open.
#   MACOS_CERTIFICATE            the Developer ID Application certificate and key, .p12 in base64
#   MACOS_CERTIFICATE_PASSWORD   its password
#   MACOS_NOTARY_APPLE_ID, MACOS_NOTARY_TEAM_ID, MACOS_NOTARY_PASSWORD
#                                the Apple account, team and app-specific password for notarytool
set -euo pipefail
binary=$1 version=${2#v} out=$3
root=$(cd "$(dirname "$0")/../.." && pwd)
mkdir -p "$out"
work=$(mktemp -d)
keychain=
cleanup() {
  [[ -z $keychain ]] || security delete-keychain "$keychain" || true
  rm -r -- "$work"
}
trap cleanup EXIT

app=$work/dmg/Patina.app
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$binary" "$app/Contents/MacOS/patina"

# The icon, drawn from the SVG at every size macOS asks for.
iconset=$work/patina.iconset
mkdir "$iconset"
for size in 16 32 128 256 512; do
  rsvg-convert -w $size -h $size "$root/assets/icon.svg" -o "$iconset/icon_${size}x$size.png"
  rsvg-convert -w $((size * 2)) -h $((size * 2)) "$root/assets/icon.svg" -o "$iconset/icon_${size}x$size@2x.png"
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/patina.icns"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>io.github.madrazaldi.patina</string>
  <key>CFBundleName</key><string>Patina</string>
  <key>CFBundleDisplayName</key><string>Patina</string>
  <key>CFBundleExecutable</key><string>patina</string>
  <key>CFBundleIconFile</key><string>patina</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version%%-*}</string>
  <key>CFBundleVersion</key><string>${version%%-*}</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.video</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSLocalNetworkUsageDescription</key><string>Patina connects to Plex servers on your network.</string>
  <key>NSAppTransportSecurity</key><dict><key>NSAllowsArbitraryLoads</key><true/></dict>
</dict></plist>
PLIST

identity=-
if [[ -n ${MACOS_CERTIFICATE:-} ]]; then
  keychain=$work/patina.keychain-db
  secret=$(uuidgen)
  security create-keychain -p "$secret" "$keychain"
  security unlock-keychain -p "$secret" "$keychain"
  base64 --decode <<< "$MACOS_CERTIFICATE" > "$work/certificate.p12"
  security import "$work/certificate.p12" -k "$keychain" -P "${MACOS_CERTIFICATE_PASSWORD:-}" -T /usr/bin/codesign >/dev/null
  security set-key-partition-list -S apple-tool:,apple: -s -k "$secret" "$keychain" >/dev/null
  # codesign looks in the search list.
  security list-keychains -d user -s "$keychain" $(security list-keychains -d user | tr -d '"')
  identity=$(security find-identity -v -p codesigning "$keychain" | sed -n 's/.*"\(Developer ID Application.*\)"/\1/p' | head -1)
  [[ -n $identity ]] || { echo "the certificate is not a Developer ID Application one" >&2; exit 1; }
fi
sign=(codesign --force --sign "$identity")
[[ $identity == - ]] || sign+=(--options runtime --timestamp)
"${sign[@]}" --entitlements "$root/tools/package/macos.entitlements" "$app"
codesign --verify --strict "$app"

ln -s /Applications "$work/dmg/Applications"
dmg=$out/Patina-$version-$(uname -m).dmg
hdiutil create -quiet -volname Patina -srcfolder "$work/dmg" -format UDZO -ov "$dmg"
[[ $identity == - ]] || "${sign[@]}" "$dmg"

if [[ $identity != - && -n ${MACOS_NOTARY_PASSWORD:-} ]]; then
  xcrun notarytool submit "$dmg" --wait --apple-id "$MACOS_NOTARY_APPLE_ID" --team-id "$MACOS_NOTARY_TEAM_ID" --password "$MACOS_NOTARY_PASSWORD"
  xcrun stapler staple "$dmg"
else
  echo "not notarized: no credentials" >&2
fi
ls -l "$dmg"
