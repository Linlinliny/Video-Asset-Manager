#!/usr/bin/env bash
set -euo pipefail

REPO_URL="${VIDMAN_REPO_URL:-https://github.com/Linlinliny/Video-Asset-Manager.git}"
REF="${VIDMAN_REF:-main}"
CARGO_HOME_DIR="${CARGO_HOME:-$HOME/.cargo}"
BIN_DIR="${VIDMAN_INSTALL_BIN_DIR:-$CARGO_HOME_DIR/bin}"

log() {
  printf '==> %s\n' "$*"
}

fail() {
  printf 'error: %s\n' "$*" >&2
  exit 1
}

need_command() {
  if ! command -v "$1" >/dev/null 2>&1; then
    fail "required command not found: $1"
  fi
}

need_command git
need_command cargo

case "$(uname -s)" in
  Darwin)
    ;;
  *)
    log "This installer is currently tested for macOS CLI usage"
    ;;
esac

mkdir -p "$BIN_DIR"
tmp="$(mktemp -d)"
cleanup() {
  rm -rf "$tmp"
}
trap cleanup EXIT

log "Downloading Video Asset Manager"
log "Repository: $REPO_URL"
log "Ref: $REF"
if ! git clone --depth 1 --branch "$REF" "$REPO_URL" "$tmp/repo"; then
  fail "failed to clone $REPO_URL at ref $REF"
fi

log "Installing vam and vidman"
cargo install --path "$tmp/repo/crates/vidman-cli" --force --root "$CARGO_HOME_DIR"

platform=""
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64)
    platform="macos-arm64"
    ;;
esac

if [ -n "$platform" ] && [ -x "$tmp/repo/vendor/ffprobe/$platform/ffprobe" ]; then
  log "Installing bundled ffprobe for $platform"
  cp "$tmp/repo/vendor/ffprobe/$platform/ffprobe" "$BIN_DIR/ffprobe"
  chmod +x "$BIN_DIR/ffprobe"
else
  log "No bundled ffprobe is available for this platform yet"
  log "vam inspect will require a packaged ffprobe or VIDMAN_FFPROBE override"
fi

log "Installed binaries"
"$BIN_DIR/vam" --version >/dev/null
"$BIN_DIR/vidman" --version >/dev/null
printf 'vam: %s\n' "$BIN_DIR/vam"
printf 'vidman: %s\n' "$BIN_DIR/vidman"
if [ -x "$BIN_DIR/ffprobe" ]; then
  printf 'ffprobe: %s\n' "$BIN_DIR/ffprobe"
fi

if ! command -v vam >/dev/null 2>&1; then
  log "Add $BIN_DIR to PATH to use vam from any terminal"
fi

log "Installation complete"
