#!/usr/bin/env bash
# Cross-compiles the self-contained FFmpeg 6.1 DLL (ffmpeg.dll, x64) that is
# shipped next to the Windows binaries (krkr-core loads it dynamically).
#
# Intended for Linux (ubuntu-latest):
#   sudo apt-get install -y gcc-mingw-w64-x86-64 nasm make
#
# Usage: scripts/ci/build-ffmpeg-windows.sh [output-path]
# Env:
#   MINGW_PREFIX          mingw cross prefix (default: x86_64-w64-mingw32)
#   FFMPEG_TARBALL        local FFmpeg tarball (skips the download)
#   KIRILUME_FFMPEG_WORK  build directory (default: under /tmp)
set -euo pipefail

OUT="${1:-dist/windows/ffmpeg.dll}"
# The script cd's into the build dir: resolve relative outputs against the
# caller's cwd first.
case "$OUT" in
  /* | [A-Za-z]:*) ;;
  *) OUT="$(pwd)/$OUT" ;;
esac
PREFIX_BIN="${MINGW_PREFIX:-x86_64-w64-mingw32}"

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/ci/ffmpeg-common.sh
source "$script_dir/ffmpeg-common.sh"

CC="${PREFIX_BIN}-gcc"
if ! command -v "$CC" >/dev/null 2>&1; then
  echo "mingw compiler not found: $CC (apt-get install gcc-mingw-w64-x86-64)" >&2
  exit 1
fi

work="${KIRILUME_FFMPEG_WORK:-${RUNNER_TEMP:-${TMPDIR:-/tmp}}/kirilume-ffmpeg-windows}"
src="$(ffmpeg_fetch_source "$work")"
build="$work/build"
mkdir -p "$build"
cd "$build"

echo "[ffmpeg-windows] configuring (CC: $CC)"
"$src/configure" \
  --prefix="$work/prefix" \
  --enable-cross-compile --arch=x86_64 --target-os=mingw32 \
  --cross-prefix="${PREFIX_BIN}-" \
  --enable-runtime-cpudetect --enable-static --disable-shared \
  "${FFMPEG_COMMON_FLAGS[@]}"

echo "[ffmpeg-windows] compiling ($(ffmpeg_nproc) jobs)"
make -j"$(ffmpeg_nproc)"

# A DLL exports nothing by default: list every symbol the engine resolves.
def="$work/ffmpeg.def"
{
  echo "EXPORTS"
  for sym in "${FFMPEG_EXPORT_SYMBOLS[@]}"; do
    echo "    $sym"
  done
} >"$def"

echo "[ffmpeg-windows] linking single ffmpeg.dll"
dll="$work/ffmpeg.dll"
"$CC" -shared -o "$dll" "$def" \
  -Wl,--whole-archive \
  "$build/libavformat/libavformat.a" \
  "$build/libavcodec/libavcodec.a" \
  "$build/libswresample/libswresample.a" \
  "$build/libswscale/libswscale.a" \
  "$build/libavutil/libavutil.a" \
  -Wl,--no-whole-archive \
  -Wl,--allow-multiple-definition \
  -Wl,-s \
  -static-libgcc \
  -lm -lbcrypt -lws2_32 -lsecur32 -luser32 -ladvapi32 -lole32 -loleaut32 \
  -luuid -lstrmiids -lshlwapi -lwinmm -lgdi32 -lshell32

echo "[ffmpeg-windows] verifying exported symbols"
exports="$("${PREFIX_BIN}-objdump" -p "$dll")"
missing=0
for sym in "${FFMPEG_EXPORT_SYMBOLS[@]}"; do
  if ! grep -qw "$sym" <<<"$exports"; then
    echo "::error::ffmpeg.dll is missing exported symbol: $sym" >&2
    missing=1
  fi
done
[ "$missing" -eq 0 ] || exit 1

mkdir -p "$(dirname "$OUT")"
cp "$dll" "$OUT"
size_mb="$(du -m "$OUT" | cut -f1)"
echo "[ffmpeg-windows] wrote $OUT (${size_mb} MB)"
