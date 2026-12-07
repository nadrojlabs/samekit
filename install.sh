#!/usr/bin/env sh
set -eu

REPO="nadrojlabs/samekit"
INSTALL_DIR="${SAMEKIT_INSTALL_DIR:-$HOME/.local/bin}"

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
  Darwin)
    case "$ARCH" in
      arm64|aarch64)
        TARGET="aarch64-apple-darwin"
        APP_ARCHIVE="SameKit-macos-arm64.app.zip"
        ;;
      x86_64|amd64)
        TARGET="x86_64-apple-darwin"
        APP_ARCHIVE="SameKit-macos-x86_64.app.zip"
        ;;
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
    APP_ARCHIVE=""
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

verify_sha256() {
  file_path="$1"
  file_name="$2"
  expected="$(awk -v file="$file_name" '$2 == file { print $1 }' "$TMPDIR/checksums.txt")"
  if [ -z "$expected" ]; then
    echo "samekit: checksum not found for $file_name" >&2
    exit 1
  fi

  if command -v sha256sum >/dev/null 2>&1; then
    actual="$(sha256sum "$file_path" | awk '{ print $1 }')"
  elif command -v shasum >/dev/null 2>&1; then
    actual="$(shasum -a 256 "$file_path" | awk '{ print $1 }')"
  else
    echo "samekit: sha256sum or shasum is required to verify download" >&2
    exit 1
  fi

  if [ "$expected" != "$actual" ]; then
    echo "samekit: checksum verification failed for $file_name!" >&2
    echo "  expected: $expected" >&2
    echo "  actual:   $actual" >&2
    exit 1
  fi
}

ensure_path_in_shell_rc() {
  case ":$PATH:" in
    *":$INSTALL_DIR:"*) return 0 ;;
  esac

  export_line="export PATH=\"$INSTALL_DIR:\$PATH\""
  updated=""
  for rc in "$HOME/.zshrc" "$HOME/.bashrc" "$HOME/.profile"; do
    if [ -f "$rc" ]; then
      if ! grep -Fq "$INSTALL_DIR" "$rc" 2>/dev/null; then
        printf '\n# Added by SameKit installer\n%s\n' "$export_line" >> "$rc"
        updated="$rc"
      fi
    fi
  done

  if [ -z "$updated" ]; then
    target_rc="$HOME/.profile"
    if [ "$OS" = "Darwin" ]; then
      target_rc="$HOME/.zshrc"
    fi
    printf '\n# Added by SameKit installer\n%s\n' "$export_line" >> "$target_rc"
    updated="$target_rc"
  fi
  echo "Added $INSTALL_DIR to PATH in $updated"
}

ARCHIVE="samekit-${TARGET}.tar.gz"
TMPDIR="$(mktemp -d)"
trap 'rm -rf "$TMPDIR"' EXIT

echo "Downloading $ARCHIVE..."
curl -fsSL "$BASE_URL/$ARCHIVE" -o "$TMPDIR/$ARCHIVE"
curl -fsSL "$BASE_URL/checksums.txt" -o "$TMPDIR/checksums.txt"
verify_sha256 "$TMPDIR/$ARCHIVE" "$ARCHIVE"

mkdir -p "$INSTALL_DIR"
tar -xzf "$TMPDIR/$ARCHIVE" -C "$TMPDIR"
mv "$TMPDIR/samekit" "$INSTALL_DIR/samekit"
chmod 755 "$INSTALL_DIR/samekit"
ensure_path_in_shell_rc

echo "Installed $("$INSTALL_DIR/samekit" --version) to $INSTALL_DIR/samekit"

# macOS: automatically install and launch the native menu bar app
if [ "$OS" = "Darwin" ] && [ -n "$APP_ARCHIVE" ] && [ "${SAMEKIT_CLI_ONLY:-0}" != "1" ]; then
  echo "Downloading macOS menu bar app ($APP_ARCHIVE)..."
  curl -fsSL "$BASE_URL/$APP_ARCHIVE" -o "$TMPDIR/$APP_ARCHIVE"
  verify_sha256 "$TMPDIR/$APP_ARCHIVE" "$APP_ARCHIVE"

  APP_DIR="/Applications"
  if [ ! -w "$APP_DIR" ]; then
    APP_DIR="$HOME/Applications"
    mkdir -p "$APP_DIR"
  fi

  pkill -x SameKit 2>/dev/null || true
  rm -rf "$APP_DIR/SameKit.app"
  ditto -x -k "$TMPDIR/$APP_ARCHIVE" "$APP_DIR"
  xattr -dr com.apple.quarantine "$APP_DIR/SameKit.app" 2>/dev/null || true
  open "$APP_DIR/SameKit.app"

  echo "Launched SameKit in your menu bar ($APP_DIR/SameKit.app)."
  echo "Click the SameKit icon in the top-right menu bar to finish setup."
  exit 0
fi

# Linux: automatically run interactive connect + enable systemd background watcher
if [ "$OS" = "Linux" ] && [ "${SAMEKIT_NO_CONNECT:-0}" != "1" ]; then
  if [ -r /dev/tty ]; then
    echo ""
    "$INSTALL_DIR/samekit" connect </dev/tty || true
  fi

  if command -v systemctl >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; then
    SERVICE_DIR="$HOME/.config/systemd/user"
    mkdir -p "$SERVICE_DIR"
    cat > "$SERVICE_DIR/samekit-watch.service" <<EOF
[Unit]
Description=SameKit background AI harness sync watcher
After=network-online.target

[Service]
ExecStart=$INSTALL_DIR/samekit watch
Restart=on-failure
RestartSec=10

[Install]
WantedBy=default.target
EOF
    systemctl --user daemon-reload >/dev/null 2>&1 || true
    systemctl --user enable --now samekit-watch.service >/dev/null 2>&1 || true
    echo "Enabled background auto-sync via systemd --user (samekit-watch.service)."
  fi
fi
