#!/usr/bin/env bash
# Builds the self-contained x86_64 libffmpeg.so shipped next to the Linux
# desktop binaries (launcher + CLI load it dynamically at runtime).
#
# Usage: scripts/ci/build-ffmpeg-linux.sh [output-path]
# Env:
#   FFMPEG_TARBALL        local FFmpeg tarball (skips the download)
#   KIRILUME_FFMPEG_WORK  build directory (default: under /tmp)
# Prereqs (ubuntu): build-essential nasm make
set -euo pipefail

OUT="${1:-dist/ffmpeg/libffmpeg.so}"
CC_BIN="${CC:-cc}"

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/ci/ffmpeg-common.sh
source "$script_dir/ffmpeg-common.sh"
OUT="$(ffmpeg_abs_path "$OUT")"

for tool in "$CC_BIN" make; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "required tool not found: $tool" >&2
    exit 1
  fi
done

work="${KIRILUME_FFMPEG_WORK:-${RUNNER_TEMP:-${TMPDIR:-/tmp}}/kirilume-ffmpeg-linux}"
src="$(ffmpeg_fetch_source "$work")"
build="$work/build"
mkdir -p "$build"
cd "$build"

echo "[ffmpeg-linux] configuring"
"$src/configure" \
  --prefix="$work/prefix" \
  --cc="$CC_BIN" \
  --enable-pic --enable-static --disable-shared \
  "${FFMPEG_COMMON_FLAGS[@]}"

echo "[ffmpeg-linux] compiling ($(ffmpeg_nproc) jobs)"
make -j"$(ffmpeg_nproc)"

echo "[ffmpeg-linux] linking single libffmpeg.so"
ver="$work/libffmpeg.ver"
ffmpeg_write_version_script "$ver"
so="$work/libffmpeg.so"
"$CC_BIN" -shared -o "$so" -Wl,-soname,libffmpeg.so \
  -Wl,--version-script="$ver" \
  -Wl,--whole-archive \
  "$build/libavformat/libavformat.a" \
  "$build/libavcodec/libavcodec.a" \
  "$build/libswresample/libswresample.a" \
  "$build/libswscale/libswscale.a" \
  "$build/libavutil/libavutil.a" \
  -Wl,--no-whole-archive \
  -Wl,--allow-multiple-definition \
  -lm -ldl
strip --strip-unneeded "$so"

echo "[ffmpeg-linux] verifying exported symbols"
missing=0
defined="$(nm -D --defined-only "$so")"
for sym in "${FFMPEG_EXPORT_SYMBOLS[@]}"; do
  if ! grep -qw "$sym" <<<"$defined"; then
    echo "::error::libffmpeg.so is missing exported symbol: $sym" >&2
    missing=1
  fi
done
[ "$missing" -eq 0 ] || exit 1

mkdir -p "$(dirname "$OUT")"
cp "$so" "$OUT"
size_mb="$(du -m "$OUT" | cut -f1)"
echo "[ffmpeg-linux] wrote $OUT (${size_mb} MB)"
