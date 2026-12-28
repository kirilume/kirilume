# Shared helpers for the self-contained FFmpeg 6.1 builds in scripts/ci
# (used by CI and runnable locally). Sourced by the build-ffmpeg-*.sh scripts.
# shellcheck shell=bash

# FFmpeg 6.1.x matches the ABI checked by the engine's dynamic loader
# (avcodec 60 / avformat 60 / avutil 58 / swscale 7 / swresample 4).
FFMPEG_VERSION="${FFMPEG_VERSION:-6.1.1}"
FFMPEG_URL="${FFMPEG_URL:-https://github.com/FFmpeg/FFmpeg/archive/refs/tags/n${FFMPEG_VERSION}.tar.gz}"
FFMPEG_SHA256="${FFMPEG_SHA256:-7c1ebea95d815e49c1e60c7ee816410dec73a81b8ac002b276780d2f9048e598}"

# Decode-only and self-contained: no programs/docs, no network, no encoders /
# muxers / devices, no avdevice/avfilter, no optional external libraries.
FFMPEG_COMMON_FLAGS=(
  --disable-programs --disable-doc
  --disable-htmlpages --disable-manpages --disable-podpages --disable-txtpages
  --disable-network --disable-encoders --disable-muxers
  --disable-indevs --disable-outdevs
  --disable-avdevice --disable-avfilter
  --disable-debug --disable-autodetect
  --disable-iconv --disable-zlib --disable-bzlib --disable-lzma --disable-sdl2
)

# Symbols the engine resolves from ffmpeg.dll / libffmpeg.so
# (crates/krkr-core/src/media/ffmpeg_backend.rs).
FFMPEG_EXPORT_SYMBOLS=(
  av_channel_layout_default av_channel_layout_uninit
  av_frame_alloc av_frame_free av_frame_unref
  av_guess_frame_rate av_mallocz
  av_new_packet av_packet_alloc av_packet_free av_packet_unref
  av_read_frame av_seek_frame
  avcodec_alloc_context3 avcodec_find_decoder avcodec_find_decoder_by_name
  avcodec_flush_buffers avcodec_free_context avcodec_get_name avcodec_open2
  avcodec_parameters_alloc avcodec_parameters_free avcodec_parameters_to_context
  avcodec_receive_frame avcodec_send_packet avcodec_version
  avformat_close_input avformat_find_stream_info avformat_open_input avformat_version
  avutil_version
  swr_alloc_set_opts2 swr_convert swr_free swr_get_out_samples swr_init swresample_version
  sws_freeContext sws_getContext sws_scale swscale_version
)

ffmpeg_nproc() {
  nproc 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo 4
}

# Resolves a possibly relative output path against the caller's cwd (build
# scripts cd into a scratch dir before writing results).
ffmpeg_abs_path() {
  case "$1" in
    /* | [A-Za-z]:*) echo "$1" ;;
    *) echo "$(pwd)/$1" ;;
  esac
}

# Writes an ld version script that exports exactly the symbols the engine
# resolves (ELF targets: Linux / Android).
ffmpeg_write_version_script() {
  local ver="$1"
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
}

# Writes a ld64 exported-symbols list (one Mach-O symbol, underscore
# prefixed, per line) for the macOS dylib.
ffmpeg_write_exports_list() {
  local list="$1"
  : >"$list"
  for sym in "${FFMPEG_EXPORT_SYMBOLS[@]}"; do
    echo "_$sym" >>"$list"
  done
}

# Fetches (unless $FFMPEG_TARBALL points at a local tarball), verifies and
# unpacks the FFmpeg source tree; prints the source directory on stdout.
ffmpeg_fetch_source() {
  local work="$1"
  mkdir -p "$work"
  local tarball="${FFMPEG_TARBALL:-}"
  if [ -z "$tarball" ]; then
    tarball="$work/ffmpeg-${FFMPEG_VERSION}.tar.gz"
    if [ ! -f "$tarball" ]; then
      echo "[ffmpeg] downloading $FFMPEG_URL" >&2
      curl -fL --retry 3 --retry-delay 2 -o "$tarball" "$FFMPEG_URL" >&2
    fi
    echo "${FFMPEG_SHA256}  ${tarball}" | sha256sum -c - >&2
  fi
  local src="$work/src/FFmpeg-n${FFMPEG_VERSION}"
  if [ ! -f "$src/configure" ]; then
    mkdir -p "$work/src"
    tar -xzf "$tarball" -C "$work/src" >&2
  fi
  if [ ! -f "$src/configure" ]; then
    echo "[ffmpeg] unexpected tarball layout (no $src/configure)" >&2
    return 1
  fi
  echo "$src"
}
