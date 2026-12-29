#!/bin/sh
set -eu
# The harness owns no vault and never launches an installed application.
work=$(mktemp -d "${TMPDIR:-/tmp}/tamiox-native-test.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
export HOME="$work" CFFIXED_USER_HOME="$work"
cat > "$work/Info.plist" <<EOF
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>test.tamiox.offscreen.$(uuidgen)</string>
<key>CFBundleExecutable</key><string>TrayFixture</string>
<key>CFBundleVersion</key><string>901</string>
<key>LSBackgroundOnly</key><true/>
</dict></plist>
EOF
xcrun clang -fobjc-arc -fblocks -mmacosx-version-min=14.0 -Wall -Wextra -Werror \
    -Wl,-sectcreate,__TEXT,__info_plist,"$work/Info.plist" \
    -framework AppKit tests/nativeTray.m src-tauri/src/terminal_paste.m -o "$work/TrayFixture"
"$work/TrayFixture"
