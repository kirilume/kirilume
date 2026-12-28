#!/usr/bin/env bash
# Builds the self-contained arm64 libffmpeg.so that is packaged into the
# Android APK (launcher/android/app/src/main/jniLibs/arm64-v8a/libffmpeg.so).
#
# Usage: scripts/ci/build-ffmpeg-android.sh [output-path]
# Env:
#   ANDROID_NDK_HOME / ANDROID_HOME  NDK location (NDK r26+)
#   FFMPEG_TARBALL                   local FFmpeg tarball (skips the download)
#   KIRILUME_FFMPEG_WORK             build directory (default: under /tmp)
set -euo pipefail

OUT="${1:-dist/android/arm64-v8a/libffmpeg.so}"
# The script cd's into the build dir: resolve relative outputs against the
# caller's cwd first.
case "$OUT" in
  /* | [A-Za-z]:*) ;;
  *) OUT="$(pwd)/$OUT" ;;
esac
API=26
ABI="aarch64-linux-android${API}"

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/ci/ffmpeg-common.sh
source "$script_dir/ffmpeg-common.sh"

find_ndk() {
  local ndk="${ANDROID_NDK_HOME:-${NDK_HOME:-}}"
  if [ -n "$ndk" ] && [ -d "$ndk/toolchains/llvm/prebuilt" ]; then
    echo "$ndk"
    return 0
  fi
  local sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
  if [ -n "$sdk" ] && [ -d "$sdk/ndk" ]; then
    ndk="$(ls -d "$sdk"/ndk/* 2>/dev/null | sort -V | tail -n1)"
    if [ -n "$ndk" ] && [ -d "$ndk/toolchains/llvm/prebuilt" ]; then
      echo "$ndk"
      return 0
    fi
  fi
  echo "Android NDK not found (set ANDROID_NDK_HOME)" >&2
  return 1
}

case "$(uname -s)" in
  Linux) host_tag="linux-x86_64" ;;
  Darwin) host_tag="darwin-x86_64" ;;
  MINGW* | MSYS* | CYGWIN* | Windows_NT) host_tag="windows-x86_64" ;;
  *)
    echo "unsupported host: $(uname -s)" >&2
    exit 1
    ;;
esac
toolchain="$(find_ndk)/toolchains/llvm/prebuilt/${host_tag}/bin"
exe=""
[ "$host_tag" = "windows-x86_64" ] && exe=".cmd"
CC="$toolchain/${ABI}-clang${exe}"
CXX="$toolchain/${ABI}-clang++${exe}"
if [ ! -x "$CC" ] && [ ! -f "$CC" ]; then
  echo "NDK clang not found: $CC" >&2
  exit 1
fi

work="${KIRILUME_FFMPEG_WORK:-${RUNNER_TEMP:-${TMPDIR:-/tmp}}/kirilume-ffmpeg-android}"
make_args=()
if [ "$host_tag" = "windows-x86_64" ]; then
  # Native clang.exe cannot use MSYS's /tmp: hand it a Windows temp dir
  # (make does not always forward TMP/TEMP from the caller's environment).
  mkdir -p "$work/tmp"
  tmp_win="$(cygpath -w "$work/tmp")"
  make_args=(TMP="$tmp_win" TEMP="$tmp_win")
fi
src="$(ffmpeg_fetch_source "$work")"
build="$work/build"
mkdir -p "$build"
cd "$build"

echo "[ffmpeg-android] configuring (NDK: ${toolchain})"
"$src/configure" \
  --prefix="$work/prefix" \
  --enable-cross-compile --arch=aarch64 --cpu=armv8-a --target-os=android \
  --cc="$CC" --cxx="$CXX" \
  --ar="$toolchain/llvm-ar" --nm="$toolchain/llvm-nm" \
  --ranlib="$toolchain/llvm-ranlib" --strip="$toolchain/llvm-strip" \
  --enable-pic --enable-static --disable-shared \
  "${FFMPEG_COMMON_FLAGS[@]}"

echo "[ffmpeg-android] compiling ($(ffmpeg_nproc) jobs)"
make -j"$(ffmpeg_nproc)" "${make_args[@]}"

echo "[ffmpeg-android] linking single libffmpeg.so"
# Export only the public API the engine resolves; hiding everything else keeps
# whole-archive internal data symbols local (non-preemptible) for PIC linking.
ver="$work/libffmpeg.ver"
{
  echo "{"
  echo "  global:"
  for sym in "${FFMPEG_EXPORT_SYMBOLS[@]}"; do
    echo "    $sym;"
  done
  echo "  local:"
  echo "    *;"
  echo "};"
} >"$ver"
so="$work/libffmpeg.so"
"$CC" -shared -o "$so" -Wl,-soname,libffmpeg.so \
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
"$toolchain/llvm-strip" --strip-unneeded "$so"

echo "[ffmpeg-android] verifying exported symbols"
missing=0
defined="$("$toolchain/llvm-nm" -D --defined-only "$so")"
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
echo "[ffmpeg-android] wrote $OUT (${size_mb} MB)"
