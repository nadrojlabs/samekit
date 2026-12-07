#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
MACOS_DIR="$ROOT_DIR/macos"
DIST_DIR="${DIST_DIR:-$ROOT_DIR/dist}"
APP_DIR="$DIST_DIR/SameKit.app"
CARGO_TARGET="${CARGO_TARGET_DIR:-/tmp/samekit-target}"
SWIFT_OUT="/tmp/samekit-swift-bin"
SWIFT_CACHE="/tmp/samekit-swift-cache"

SDK="${SDKROOT:-}"
if [ -z "$SDK" ] && [ -d "/Library/Developer/CommandLineTools/SDKs/MacOSX26.5.sdk" ]; then
  SDK="/Library/Developer/CommandLineTools/SDKs/MacOSX26.5.sdk"
fi
if [ -z "$SDK" ]; then
  SDK="$(xcrun --sdk macosx --show-sdk-path)"
fi
export PATH="$HOME/.cargo/bin:$PATH"

echo "==> Building Rust samekit engine (release)..."
SDKROOT="$SDK" CARGO_TARGET_DIR="$CARGO_TARGET" \
  cargo build --manifest-path "$ROOT_DIR/Cargo.toml" --release --offline

echo "==> Building SwiftUI SameKit menu bar app (release)..."
mkdir -p "$SWIFT_OUT" "$SWIFT_CACHE"
swiftc \
  -O \
  -parse-as-library \
  -sdk "$SDK" \
  -module-cache-path "$SWIFT_CACHE" \
  -target arm64-apple-macosx14.0 \
  -framework SwiftUI \
  -framework AppKit \
  -framework ServiceManagement \
  -o "$SWIFT_OUT/SameKit" \
  "$MACOS_DIR"/Sources/SameKitApp/*.swift

echo "==> Assembling $APP_DIR..."
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"

cp "$MACOS_DIR/Info.plist" "$APP_DIR/Contents/Info.plist"
cp "$SWIFT_OUT/SameKit" "$APP_DIR/Contents/MacOS/SameKit"
cp "$CARGO_TARGET/release/samekit" "$APP_DIR/Contents/Resources/samekit"

echo "==> Ad-hoc code signing $APP_DIR..."
codesign --force --deep --sign - "$APP_DIR"

echo "ok Built $APP_DIR"
