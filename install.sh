#!/usr/bin/env sh
set -eu

REPO="nadrojlabs/samekit"
INSTALL_DIR="${SAMEKIT_INSTALL_DIR:-$HOME/.local/bin}"

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
  Darwin)
    case "$ARCH" in
      arm64|aarch64) TARGET="aarch64-apple-darwin" ;;
      x86_64|amd64)  TARGET="x86_64-apple-darwin" ;;
      *)
        echo "samekit: unsupported macOS architecture: $ARCH" >&2
        exit 1
        ;;
    esac
    ;;
  Linux)
    case "$ARCH" in
      x86_64|amd64)  TARGET="x86_64-unknown-linux-gnu" ;;
      arm64|aarch64) TARGET="aarch64-unknown-linux-gnu" ;;
      *)
        echo "samekit: unsupported Linux architecture: $ARCH" >&2
        exit 1
        ;;
    esac
    ;;
  *)
    echo "samekit: unsupported OS: $OS (on Windows, run: irm https://samekit.dev/install.ps1 | iex)" >&2
    exit 1
    ;;
esac

if [ -n "${SAMEKIT_VERSION:-}" ]; then
  BASE_URL="https://github.com/$REPO/releases/download/$SAMEKIT_VERSION"
else
  BASE_URL="https://github.com/$REPO/releases/latest/download"
fi

ARCHIVE="samekit-${TARGET}.tar.gz"
TMPDIR="$(mktemp -d)"
trap 'rm -rf "$TMPDIR"' EXIT

echo "Downloading $ARCHIVE..."
curl -fsSL "$BASE_URL/$ARCHIVE" -o "$TMPDIR/$ARCHIVE"
curl -fsSL "$BASE_URL/checksums.txt" -o "$TMPDIR/checksums.txt"

EXPECTED_SHA="$(awk -v file="$ARCHIVE" '$2 == file { print $1 }' "$TMPDIR/checksums.txt")"
if [ -z "$EXPECTED_SHA" ]; then
  echo "samekit: checksum not found for $ARCHIVE" >&2
  exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
  ACTUAL_SHA="$(sha256sum "$TMPDIR/$ARCHIVE" | awk '{ print $1 }')"
elif command -v shasum >/dev/null 2>&1; then
  ACTUAL_SHA="$(shasum -a 256 "$TMPDIR/$ARCHIVE" | awk '{ print $1 }')"
else
  echo "samekit: sha256sum or shasum is required to verify download" >&2
  exit 1
fi

if [ "$EXPECTED_SHA" != "$ACTUAL_SHA" ]; then
  echo "samekit: checksum verification failed!" >&2
  echo "  expected: $EXPECTED_SHA" >&2
  echo "  actual:   $ACTUAL_SHA" >&2
  exit 1
fi

mkdir -p "$INSTALL_DIR"
tar -xzf "$TMPDIR/$ARCHIVE" -C "$TMPDIR"
mv "$TMPDIR/samekit" "$INSTALL_DIR/samekit"
chmod 755 "$INSTALL_DIR/samekit"

echo "Installed $("$INSTALL_DIR/samekit" --version) to $INSTALL_DIR/samekit"
case ":$PATH:" in
  *":$INSTALL_DIR:"*) ;;
  *)
    echo "Add $INSTALL_DIR to your PATH:"
    echo "  export PATH=\"$INSTALL_DIR:\$PATH\""
    ;;
esac
echo ""
echo "Next steps:"
echo "  samekit init"
echo "  samekit connect"
