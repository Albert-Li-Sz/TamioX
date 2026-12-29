#!/usr/bin/env bash
# Distribution builds only. Keep ordinary test jobs free of signing credentials.
set -euo pipefail
umask 077
# On macOS Bash 3, a failed [[ ... ]] test alone does not abort under set -e.
[[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_OS:-}" == macOS ]] || exit 1
[[ "$GITHUB_REF" =~ ^refs/tags/v[0-9]+\.[0-9]+\.[0-9]+$ && "$TAMIOX_APPLE_TEAM_ID" =~ ^[A-Z0-9]{10}$ ]] || exit 1
: "${DEVELOPER_ID_P12:?Missing Developer ID Application certificate}"
: "${DEVELOPER_ID_P12_PASSWORD:?Missing certificate password}"
: "${NOTARY_APPLE_ID:?Missing notary account}"
: "${NOTARY_PASSWORD:?Missing app-specific password}"

work=$(mktemp -d "$RUNNER_TEMP/tamiox-sign.XXXXXX")
keychain="$work/signing.keychain-db"
cleanup() {
  security delete-keychain "$keychain" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT
password=$(uuidgen)
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 10800 "$keychain"
security unlock-keychain -p "$password" "$keychain"
printf '%s' "$DEVELOPER_ID_P12" | base64 --decode > "$work/cert.p12"
security import "$work/cert.p12" -k "$keychain" -P "$DEVELOPER_ID_P12_PASSWORD" \
  -f pkcs12 -T /usr/bin/codesign -T /usr/bin/security >/dev/null
rm "$work/cert.p12"
unset DEVELOPER_ID_P12 DEVELOPER_ID_P12_PASSWORD
security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain" >/dev/null
identity=$(security find-identity -v -p codesigning "$keychain" | \
  awk -v team="($TAMIOX_APPLE_TEAM_ID)" '/Developer ID Application:/ && index($0, team) { print $2 }')
[[ "$identity" =~ ^[A-Fa-f0-9]{40}$ ]] || exit 1
umask 022

notarize() {
  xcrun notarytool submit "$1" --apple-id "$NOTARY_APPLE_ID" --password "$NOTARY_PASSWORD" \
    --team-id "$TAMIOX_APPLE_TEAM_ID" --wait --output-format json > "$work/result.json"
  test "$(plutil -extract status raw "$work/result.json")" = Accepted
  xcrun stapler staple "$2"
  xcrun stapler validate "$2"
}

bundle=src-tauri/target/release/bundle
app="$bundle/macos/TamioX.app"
image="$bundle/dmg/TamioX_${GITHUB_REF_NAME#v}_aarch64.dmg"
test "$(uname -m)" = arm64
test "$(plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist")" = com.albertli.tamiox
test "$(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist")" = "${GITHUB_REF_NAME#v}"
codesign --force --options runtime --timestamp --keychain "$keychain" --sign "$identity" "$app"
codesign --verify --deep --strict "$app"
ditto -c -k --keepParent "$app" "$work/app.zip"
notarize "$work/app.zip" "$app"
spctl --assess --type execute "$app"

mkdir -p "$bundle/dmg" "$work/volume"
ditto "$app" "$work/volume/TamioX.app"
ln -s /Applications "$work/volume/Applications"
hdiutil create -volname TamioX -format UDZO -srcfolder "$work/volume" "$image"
codesign --force --timestamp --keychain "$keychain" --sign "$identity" "$image"
notarize "$image" "$image"
codesign --verify --strict "$image"
spctl --assess --type open --context context:primary-signature "$image"
