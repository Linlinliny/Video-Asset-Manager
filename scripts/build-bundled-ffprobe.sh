#!/usr/bin/env bash
set -euo pipefail

FFMPEG_VERSION="8.1.1"
FFMPEG_SOURCE_URL="https://ffmpeg.org/releases/ffmpeg-${FFMPEG_VERSION}.tar.xz"
FFMPEG_SOURCE_SHA256="b6863adde98898f42602017462871b5f6333e65aec803fdd7a6308639c52edf3"

usage() {
  cat <<'USAGE'
Build the project-bundled ffprobe from pinned upstream FFmpeg source.

Usage:
  scripts/build-bundled-ffprobe.sh [--platform PLATFORM] [--jobs N]

Supported PLATFORM values:
  macos-arm64
  macos-x86_64
  linux-arm64
  linux-x86_64

Defaults to the current host platform. The output is written to:
  vendor/ffprobe/<platform>/ffprobe

This script intentionally does not use Homebrew ffprobe. It downloads the
official FFmpeg source archive, verifies SHA-256, and builds ffprobe with
bundled FFmpeg libraries and no autodetected third-party libraries.
USAGE
}

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
platform=""
jobs="$(sysctl -n hw.ncpu 2>/dev/null || nproc 2>/dev/null || echo 4)"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --platform)
      platform="${2:-}"
      shift 2
      ;;
    --jobs)
      jobs="${2:-}"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

host_platform() {
  local os arch
  os="$(uname -s)"
  arch="$(uname -m)"
  case "${os}:${arch}" in
    Darwin:arm64) echo "macos-arm64" ;;
    Darwin:x86_64) echo "macos-x86_64" ;;
    Linux:aarch64) echo "linux-arm64" ;;
    Linux:x86_64) echo "linux-x86_64" ;;
    *) echo "unsupported host platform: ${os}/${arch}" >&2; exit 2 ;;
  esac
}

platform="${platform:-$(host_platform)}"

case "$platform" in
  macos-arm64|macos-x86_64|linux-arm64|linux-x86_64) ;;
  *)
    echo "unsupported platform: $platform" >&2
    exit 2
    ;;
esac

need_cmd() {
  if ! command -v "$1" >/dev/null 2>&1; then
    echo "missing required command: $1" >&2
    exit 19
  fi
}

need_cmd curl
need_cmd shasum
need_cmd tar
need_cmd make
need_cmd cc

work_dir="${repo_root}/target/ffprobe-build/${platform}"
archive="${work_dir}/ffmpeg-${FFMPEG_VERSION}.tar.xz"
src_dir="${work_dir}/ffmpeg-${FFMPEG_VERSION}"
out_dir="${repo_root}/vendor/ffprobe/${platform}"
out_bin="${out_dir}/ffprobe"

mkdir -p "$work_dir" "$out_dir"

if [[ ! -f "$archive" ]]; then
  curl -fL --retry 3 --output "$archive" "$FFMPEG_SOURCE_URL"
fi

actual_sha="$(shasum -a 256 "$archive" | awk '{print $1}')"
if [[ "$actual_sha" != "$FFMPEG_SOURCE_SHA256" ]]; then
  echo "source archive sha256 mismatch" >&2
  echo "expected: $FFMPEG_SOURCE_SHA256" >&2
  echo "actual:   $actual_sha" >&2
  exit 19
fi

rm -rf "$src_dir"
tar -C "$work_dir" -xf "$archive"

configure_flags=(
  "--disable-autodetect"
  "--disable-doc"
  "--disable-debug"
  "--disable-ffmpeg"
  "--disable-ffplay"
  "--enable-ffprobe"
  "--enable-static"
  "--disable-shared"
)

case "$platform" in
  macos-arm64)
    configure_flags+=("--arch=arm64")
    ;;
  macos-x86_64)
    configure_flags+=("--arch=x86_64")
    ;;
  linux-arm64)
    configure_flags+=("--arch=aarch64")
    ;;
  linux-x86_64)
    configure_flags+=("--arch=x86_64")
    ;;
esac

(
  cd "$src_dir"
  ./configure "${configure_flags[@]}"
  make -j "$jobs" ffprobe
)

install -m 0755 "$src_dir/ffprobe" "$out_bin"

binary_sha="$(shasum -a 256 "$out_bin" | awk '{print $1}')"
"$out_bin" -version | sed -n '1,3p'
echo "built: $out_bin"
echo "source_sha256: $FFMPEG_SOURCE_SHA256"
echo "binary_sha256: $binary_sha"
