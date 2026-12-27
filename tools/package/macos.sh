#!/usr/bin/env bash
# Run from the repository root. An unsigned local build needs no Apple account.
set -euo pipefail
binary=$1
name=$2
version=${GITHUB_REF_NAME#v}
dir=$(mktemp -d)
app="$dir/Patina.app"
mkdir -p "$app/Contents/MacOS"
install -m755 "$binary" "$app/Contents/MacOS/patina"
cat >"$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>patina</string>
<key>CFBundleIdentifier</key><string>dev.madrazaldi.patina.desktop</string>
<key>CFBundleName</key><string>Patina</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>${GITHUB_RUN_NUMBER:-1}</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
plutil -lint "$app/Contents/Info.plist"
if [[ -n "${APPLE_P12:-}" ]]; then
    keychain="$RUNNER_TEMP/patina-$$.keychain-db"
    pass=$(openssl rand -hex 32)
    trap 'security delete-keychain "$keychain"' EXIT
    security create-keychain -p "$pass" "$keychain"
    security unlock-keychain -p "$pass" "$keychain"
    printf %s "$APPLE_P12" | base64 -D >"$RUNNER_TEMP/developer.p12"
    security import "$RUNNER_TEMP/developer.p12" -k "$keychain" -P "$APPLE_P12_PASSWORD" -T /usr/bin/codesign
    security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$pass" "$keychain" >/dev/null
    security list-keychains -d user -s "$keychain"
    codesign --force --options runtime --timestamp --sign "$APPLE_SIGN_ID" "$app"
    codesign --verify --strict "$app"
    ditto -c -k --keepParent "$app" "$RUNNER_TEMP/Patina.zip"
    xcrun notarytool submit "$RUNNER_TEMP/Patina.zip" --apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" --password "$APPLE_APP_PASSWORD" --wait
    xcrun stapler staple "$app"
    spctl --assess --type execute "$app"
    cp "$app/Contents/MacOS/patina" "$binary"
else
    echo "::warning::No Apple certificate configured. Creating an ad-hoc signed DMG without notarization."
    codesign --force --sign - "$app"
fi
ln -s /Applications "$dir/Applications"
hdiutil create -volname Patina -srcfolder "$dir" -format UDZO "$name.dmg"
