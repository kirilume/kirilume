#!/usr/bin/env bash
# Builds the self-contained arm64 libffmpeg.dylib shipped next to the macOS
# binaries (launcher + CLI load it dynamically at runtime).
#
# Usage: scripts/ci/build-ffmpeg-macos.sh [output-path]
# Env:
#   FFMPEG_TARBALL        local FFmpeg tarball (skips the download)
#   KIRILUME_FFMPEG_WORK  build directory (default: under $TMPDIR)
# Requires a macOS host with Xcode command line tools (clang, make, patch).
set -euo pipefail

OUT="${1:-dist/ffmpeg/libffmpeg.dylib}"

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/ci/ffmpeg-common.sh
source "$script_dir/ffmpeg-common.sh"
OUT="$(ffmpeg_abs_path "$OUT")"

if [ "$(uname -s)" != Darwin ]; then
  echo "build-ffmpeg-macos.sh must run on macOS (use a macos runner)" >&2
  exit 1
fi

work="${KIRILUME_FFMPEG_WORK:-${TMPDIR:-/tmp}/kirilume-ffmpeg-macos}"
src="$(ffmpeg_fetch_source "$work")"

# libavcodec and libswscale both compile libavutil/half2float.c, so the whole
# library contains two copies of ff_init_half2float_tables. ELF/PE links pass
# --allow-multiple-definition, but ld64 has no equivalent: rename the
# libswscale copy (same fix as the upstream distro patches).
if ! grep -q half2float_tables_swscale "$src/libswscale/half2float.c"; then
  (
    cd "$src"
    patch -p1 --forward <<'PATCH'
--- a/libswscale/half2float.c
+++ b/libswscale/half2float.c
@@ -16,4 +16,5 @@
  * Foundation, Inc., 51 Franklin Street, Fifth Floor, Boston, MA 02110-1301 USA
  */
 
+#define ff_init_half2float_tables ff_init_half2float_tables_swscale
 #include "libavutil/half2float.c"
--- a/libswscale/slice.c
+++ b/libswscale/slice.c
@@ -286,7 +286,7 @@ int ff_init_filters(SwsContext * c)
         c->h2f_tables = av_malloc(sizeof(*c->h2f_tables));
         if (!c->h2f_tables)
             return AVERROR(ENOMEM);
-        ff_init_half2float_tables(c->h2f_tables);
+        ff_init_half2float_tables_swscale(c->h2f_tables);
         c->input_opaque = c->h2f_tables;
     }
 
--- a/libswscale/swscale_internal.h
+++ b/libswscale/swscale_internal.h
@@ -37,6 +37,8 @@
 #include "libavutil/ppc/util_altivec.h"
 #include "libavutil/half2float.h"
 
+void ff_init_half2float_tables_swscale(Half2FloatTables *t);
+
 #define STR(s) AV_TOSTRING(s) // AV_STRINGIFY is too long
 
 #define YUVRGB_TABLE_HEADROOM 512
PATCH
  )
fi

build="$work/build"
mkdir -p "$build"
cd "$build"

echo "[ffmpeg-macos] configuring"
"$src/configure" \
  --prefix="$work/prefix" \
  --cc=clang --cxx=clang++ \
  --enable-static --disable-shared \
  "${FFMPEG_COMMON_FLAGS[@]}"

echo "[ffmpeg-macos] compiling ($(ffmpeg_nproc) jobs)"
make -j"$(ffmpeg_nproc)"

echo "[ffmpeg-macos] linking single libffmpeg.dylib"
exports="$work/exports.txt"
ffmpeg_write_exports_list "$exports"
dylib="$work/libffmpeg.dylib"
clang -dynamiclib -o "$dylib" \
  -install_name @rpath/libffmpeg.dylib \
  -Wl,-exported_symbols_list,"$exports" \
  -Wl,-all_load \
  "$build/libavformat/libavformat.a" \
  "$build/libavcodec/libavcodec.a" \
  "$build/libswresample/libswresample.a" \
  "$build/libswscale/libswscale.a" \
  "$build/libavutil/libavutil.a"
strip -x "$dylib"

echo "[ffmpeg-macos] verifying exported symbols"
missing=0
defined="$(nm -gU "$dylib")"
for sym in "${FFMPEG_EXPORT_SYMBOLS[@]}"; do
  if ! grep -qw "_$sym" <<<"$defined"; then
    echo "::error::libffmpeg.dylib is missing exported symbol: $sym" >&2
    missing=1
  fi
done
[ "$missing" -eq 0 ] || exit 1

mkdir -p "$(dirname "$OUT")"
cp "$dylib" "$OUT"
size_mb="$(du -m "$OUT" | cut -f1)"
echo "[ffmpeg-macos] wrote $OUT (${size_mb} MB)"
