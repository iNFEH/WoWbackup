#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 2 ]]; then
    echo "Usage: $0 <release binary> <output AppImage>" >&2
    exit 2
fi

packaging_dir=$(cd -- "$(dirname -- "$0")" && pwd)
binary=$(realpath -e -- "$1")
output=$(realpath -m -- "$2")
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT

cd -- "$work"
tool=linuxdeploy-x86_64.AppImage
version=1-alpha-20251107-1
curl --fail --silent --show-error --location --retry 3 \
    --output "$tool" \
    "https://github.com/linuxdeploy/linuxdeploy/releases/download/$version/$tool"
printf '%s  %s\n' c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d "$tool" \
    | sha256sum --check
chmod +x -- "$tool"

# Extract without FUSE and skip linuxdeploy's strip, which cannot read RELR sections.
LDAI_OUTPUT="$output" APPIMAGE_EXTRACT_AND_RUN=1 NO_STRIP=1 "./$tool" \
    --appdir AppDir \
    --executable "$binary" \
    --desktop-file "$packaging_dir/io.github.wow-backup.desktop" \
    --icon-file "$packaging_dir/io.github.wow-backup.svg" \
    --output appimage
test -x "$output"
