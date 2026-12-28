#!/usr/bin/env bash
# Builds the eframe launcher (kirilume-ui) for iOS arm64 and packs an ad-hoc
# signed .ipa (Payload/Kirilume.app) that can be sideloaded after re-signing
# with a developer certificate (AltStore, Sideloadly, ...).
#
# Usage: launcher/scripts/build-ios-app.sh [output.ipa]
# Requires: macOS with Xcode command line tools (iPhoneOS SDK) and the
# aarch64-apple-ios Rust target (`rustup target add aarch64-apple-ios`).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
LAUNCHER_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_DIR="$(cd "$LAUNCHER_DIR/.." && pwd)"

OUT="${1:-$REPO_DIR/kirilume-ios-arm64.ipa}"
case "$OUT" in
  /*) ;;
  *) OUT="$(pwd)/$OUT" ;;
esac

if [ "$(uname -s)" != Darwin ]; then
  echo "build-ios-app.sh must run on macOS (use a macos runner)" >&2
  exit 1
fi

TARGET=aarch64-apple-ios
APP_NAME=Kirilume
BUNDLE_ID=app.kirilume.launcher
# Keep in sync with launcher/ios/Info.plist (MinimumOSVersion).
export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-15.0}"

echo "[ios] building kirilume-ui (release, $TARGET)"
(cd "$LAUNCHER_DIR" && cargo build --release --target "$TARGET" -p kirilume-ui --bin kirilume-launcher)

BIN="$LAUNCHER_DIR/target/$TARGET/release/kirilume-launcher"
if [ ! -f "$BIN" ]; then
  echo "build output missing: $BIN" >&2
  exit 1
fi

WORK="${KIRILUME_IOS_WORK:-${RUNNER_TEMP:-${TMPDIR:-/tmp}}/kirilume-ios}"
APP="$WORK/Payload/$APP_NAME.app"
rm -rf "$WORK"
mkdir -p "$APP"

cp "$BIN" "$APP/$APP_NAME"
chmod 755 "$APP/$APP_NAME"
cp "$LAUNCHER_DIR/ios/Info.plist" "$APP/Info.plist"
printf 'APPL????' >"$APP/PkgInfo"
plutil -lint "$APP/Info.plist" >/dev/null

# App icons listed via the legacy CFBundleIconFiles keys (generated with sips
# from the shared launcher icon, so no asset catalog / actool is required).
ICON_SRC="$LAUNCHER_DIR/kirilume-ui/assets/icon.png"
if [ -f "$ICON_SRC" ]; then
  for spec in "Icon-60:60" "Icon-60@2x:120" "Icon-60@3x:180" "Icon-76:76" \
    "Icon-76@2x:152" "Icon-83.5@2x:167" "Icon-1024:1024"; do
    name="${spec%%:*}"
    size="${spec##*:}"
    sips -z "$size" "$size" "$ICON_SRC" --out "$APP/$name.png" >/dev/null
  done
fi

# Ad-hoc signature (required for the arm64 Mach-O to load; sideloading tools
# replace it with the user's certificate + provisioning profile). No timestamp
# server is contacted.
codesign --force --sign - "$APP"
codesign --verify --strict "$APP"

echo "[ios] bundle $BUNDLE_ID:"
file "$APP/$APP_NAME"
ls -la "$APP"

rm -f "$OUT"
mkdir -p "$(dirname "$OUT")"
(cd "$WORK" && zip -qry "$OUT" Payload)
size_mb="$(du -m "$OUT" | cut -f1)"
echo "[ios] wrote $OUT (${size_mb} MB)"
