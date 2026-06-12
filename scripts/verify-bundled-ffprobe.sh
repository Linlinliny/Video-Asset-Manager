#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
manifest="${repo_root}/vendor/ffprobe/manifest.toml"

if [[ ! -f "$manifest" ]]; then
  echo "missing manifest: $manifest" >&2
  exit 19
fi

current_platform() {
  case "$(uname -s):$(uname -m)" in
    Darwin:arm64) echo "macos-arm64" ;;
    Darwin:x86_64) echo "macos-x86_64" ;;
    Linux:aarch64) echo "linux-arm64" ;;
    Linux:x86_64) echo "linux-x86_64" ;;
    *) echo "unsupported host platform: $(uname -s)/$(uname -m)" >&2; exit 2 ;;
  esac
}

platform="${1:-$(current_platform)}"

awk -v platform="$platform" '
  $0 == "[[artifacts]]" { in_artifact = 1; matched = 0; next }
  in_artifact && $1 == "platform" {
    matched = ($3 == "\"" platform "\"")
  }
  in_artifact && matched && $1 == "binary_path" {
    value = $3
    gsub(/^"|"$/, "", value)
    print "binary_path=" value
  }
  in_artifact && matched && $1 == "binary_sha256" {
    value = $3
    gsub(/^"|"$/, "", value)
    print "binary_sha256=" value
  }
' "$manifest" >"${repo_root}/target/ffprobe-manifest-${platform}.env"

# shellcheck disable=SC1090
source "${repo_root}/target/ffprobe-manifest-${platform}.env"

if [[ -z "${binary_path:-}" || -z "${binary_sha256:-}" ]]; then
  echo "manifest entry for ${platform} is incomplete" >&2
  exit 19
fi

binary="${repo_root}/${binary_path}"
if [[ ! -x "$binary" ]]; then
  echo "bundled ffprobe is missing or not executable: $binary_path" >&2
  exit 19
fi

actual_sha="$(shasum -a 256 "$binary" | awk '{print $1}')"
if [[ "$actual_sha" != "$binary_sha256" ]]; then
  echo "bundled ffprobe sha256 mismatch for ${platform}" >&2
  echo "expected: $binary_sha256" >&2
  echo "actual:   $actual_sha" >&2
  exit 19
fi

"$binary" -version | sed -n '1p'
echo "verified: $binary_path"
echo "binary_sha256: $actual_sha"
