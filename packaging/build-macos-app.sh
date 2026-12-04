#!/usr/bin/env bash
set -euo pipefail

if [[ $(uname -s) != Darwin ]]; then
    echo "This script requires macOS and the Xcode command line tools." >&2
    exit 1
fi
if [[ -n ${MACOS_NOTARY_PROFILE:-} && -z ${MACOS_SIGN_IDENTITY:-} ]]; then
    echo "Notarization requires a Developer ID Application identity in MACOS_SIGN_IDENTITY." >&2
    exit 1
fi

cd "$(dirname "$0")/.."
export MACOSX_DEPLOYMENT_TARGET=12.0
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-"$PWD/target"}"
output_dir="$CARGO_TARGET_DIR/macos"
package_id=$(cargo pkgid --locked)
version="${package_id##*#}"
version="${version##*@}"
bundle_version="${version%%+*}"

cargo build --locked --release --target aarch64-apple-darwin
cargo build --locked --release --target x86_64-apple-darwin

mkdir -p "$output_dir"
staging=$(mktemp -d "$output_dir/.package.XXXXXX")
trap 'rm -rf "$staging"' EXIT

app="$staging/Yandex Music Rust.app"
executable="$app/Contents/MacOS/yandex-music-rust"
resources="$app/Contents/Resources"
mkdir -p "$(dirname "$executable")" "$resources"
xcrun lipo -create \
    "$CARGO_TARGET_DIR/aarch64-apple-darwin/release/yandex-music-rust" \
    "$CARGO_TARGET_DIR/x86_64-apple-darwin/release/yandex-music-rust" \
    -output "$executable"
xcrun lipo -verify_arch arm64 x86_64 "$executable"
chmod 755 "$executable"

plist="$app/Contents/Info.plist"
cp packaging/macos-Info.plist "$plist"
plutil -replace CFBundleShortVersionString -string "$bundle_version" "$plist"
plutil -replace CFBundleVersion -string "$bundle_version" "$plist"
plutil -replace LSMinimumSystemVersion -string "$MACOSX_DEPLOYMENT_TARGET" "$plist"
plutil -lint "$plist"

iconset="$staging/AppIcon.iconset"
mkdir "$iconset"
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" assets/app.png --out "$iconset/icon_${size}x${size}.png" >/dev/null
    retina_size=$((size * 2))
    sips -z "$retina_size" "$retina_size" assets/app.png \
        --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$resources/AppIcon.icns"
cp LICENSE-UPSTREAM "$resources/"

if [[ -n ${MACOS_SIGN_IDENTITY:-} ]]; then
    codesign --force --options runtime --timestamp --sign "$MACOS_SIGN_IDENTITY" "$app"
else
    codesign --force --sign - "$app"
fi
codesign --verify --strict "$app"

archive="yandex-music-rust-${version}-macOS-universal.zip"
ditto -c -k --keepParent "$app" "$staging/$archive"
if [[ -n ${MACOS_NOTARY_PROFILE:-} ]]; then
    xcrun notarytool submit "$staging/$archive" --keychain-profile "$MACOS_NOTARY_PROFILE" --wait
    xcrun stapler staple "$app"
    xcrun stapler validate "$app"
    rm "$staging/$archive"
    ditto -c -k --keepParent "$app" "$staging/$archive"
fi
(
    cd "$staging"
    shasum -a 256 "$archive" > "$archive.sha256"
)
mv -f "$staging/$archive" "$staging/$archive.sha256" "$output_dir/"
printf '%s\n' "$output_dir/$archive"
