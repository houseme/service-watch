#!/bin/bash
# Local ad-hoc signed app, not a notarized distribution.
set -euo pipefail
cd "$(dirname "$0")/.."
[[ $(uname -s) == Darwin ]] || { echo "macOS required" >&2; exit 1; }
if [[ $# == 0 ]]; then
    metadata=$(cargo metadata --locked --no-deps --format-version 1)
    version=$(jq -er '.packages[] | select(.name=="monitor-agent") | .version' <<<"$metadata")
    target=$(jq -er .target_directory <<<"$metadata")
    cargo build --locked --release -p monitor-agent --no-default-features --features desktop,postgres --bin monitor-server --bin monitor-desktop
    binary="$target/release/monitor-desktop"
    app="$target/release/Service Watch.app"
elif [[ $# == 4 && $1 == --stage ]]; then
    # CI already built the requested target. Never overwrite its headless Server.
    binary=$2
    version=$3
    app=$4
else
    echo "Usage: $0 [--stage BINARY VERSION APP_PATH]" >&2
    exit 2
fi
mkdir -p "$app/Contents/MacOS"
install -m 755 "$binary" "$app/Contents/MacOS/monitor-desktop"
# Keep the marketing version numeric and use the Apple final-candidate suffix.
short_version=${version%%-*}
build_version=$short_version
if [[ $version =~ -rc\.([1-9][0-9]*)$ ]]; then
    build_version="${short_version}fc${BASH_REMATCH[1]}"
fi
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>monitor-desktop</string>
    <key>CFBundleIdentifier</key><string>com.houseme.service-watch.desktop</string>
    <key>CFBundleName</key><string>Service Watch</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$short_version</string>
    <key>CFBundleVersion</key><string>$build_version</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign - "$app"
codesign --verify --strict "$app"
echo "$app"
