// Builds the eframe launcher (kirilume-ui) as an arm64 Android cdylib and
// copies libkirilume_ui.so into android/app/src/main/jniLibs, so the APK's
// NativeActivity (android.app.lib_name=kirilume_ui) can load it.
//
// Usage: node scripts/build-android-lib.mjs
import { spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, readdirSync, statSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const launcherDir = join(dirname(fileURLToPath(import.meta.url)), "..");
const target = "aarch64-linux-android";
const machine =
  process.platform === "win32"
    ? "windows-x86_64"
    : process.platform === "darwin"
      ? "darwin-x86_64"
      : "linux-x86_64";
const exe = process.platform === "win32" ? ".cmd" : "";

function findNdk() {
  const candidates = [process.env.ANDROID_NDK_HOME, process.env.NDK_HOME].filter(Boolean);
  const sdk = process.env.ANDROID_HOME || process.env.ANDROID_SDK_ROOT;
  if (sdk) {
    const ndkDir = join(sdk, "ndk");
    if (existsSync(ndkDir)) {
      for (const name of readdirSync(ndkDir).sort().reverse()) candidates.push(join(ndkDir, name));
    }
  }
  const ndk = candidates.find((p) => existsSync(join(p, "toolchains", "llvm", "prebuilt")));
  if (!ndk) throw new Error("Android NDK not found (set ANDROID_NDK_HOME)");
  return ndk;
}

const ndk = findNdk();
const toolchain = join(ndk, "toolchains", "llvm", "prebuilt", machine, "bin");
const clang = join(toolchain, `aarch64-linux-android26-clang${exe}`);
if (!existsSync(clang)) throw new Error(`NDK clang not found: ${clang}`);

const env = {
  ...process.env,
  CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER: clang,
  CC_aarch64_linux_android: clang,
  CXX_aarch64_linux_android: join(toolchain, `aarch64-linux-android26-clang++${exe}`),
  AR_aarch64_linux_android: join(toolchain, "llvm-ar.exe"),
};

console.log(`[android:lib] cargo build -p kirilume-ui --lib --release --target ${target}`);
const res = spawnSync(
  "cargo",
  ["build", "-p", "kirilume-ui", "--lib", "--release", "--target", target,
    ...(process.env.KRKR_UI_FEATURES ? ["--features", process.env.KRKR_UI_FEATURES] : [])],
  { cwd: launcherDir, env, stdio: "inherit" },
);
if (res.status !== 0) process.exit(res.status ?? 1);

const built = join(launcherDir, "target", target, "release", "libkirilume_ui.so");
if (!existsSync(built)) throw new Error(`build output missing: ${built}`);

const destDir = join(launcherDir, "android", "app", "src", "main", "jniLibs", "arm64-v8a");
mkdirSync(destDir, { recursive: true });
const dest = join(destDir, "libkirilume_ui.so");
copyFileSync(built, dest);
const mb = (statSync(dest).size / 1024 / 1024).toFixed(1);
console.log(`[android:lib] synced ${dest} (${mb} MB)`);

// Package the self-contained FFmpeg 6.1 shared library next to the launcher
// library so the engine's optional ffmpeg movie backend is available in the
// APK. Override the source with KRKR_FFMPEG_SO=... (or FFMPEG_SO /
// ANDROID_FFMPEG_SO) and drop a copy into launcher/vendor/ffmpeg/arm64-v8a to
// avoid depending on an external checkout.
function findFfmpegSo() {
  const explicit = process.env.KRKR_FFMPEG_SO || process.env.FFMPEG_SO || process.env.ANDROID_FFMPEG_SO;
  if (explicit) {
    if (!existsSync(explicit)) {
      throw new Error(`FFmpeg library not found: ${explicit}`);
    }
    return explicit;
  }
  const workspaceDir = join(launcherDir, "..");
  const referenceOut = join(workspaceDir, "..", "NimbusVN", "out", "android", "app", "intermediates");
  const candidates = [
    join(destDir, "libffmpeg.so"),
    join(launcherDir, "vendor", "ffmpeg", "arm64-v8a", "libffmpeg.so"),
    join(workspaceDir, "vendor", "ffmpeg", "arm64-v8a", "libffmpeg.so"),
    join(
      referenceOut,
      "stripped_native_libs",
      "release",
      "stripReleaseDebugSymbols",
      "out",
      "lib",
      "arm64-v8a",
      "libffmpeg.so",
    ),
    join(
      referenceOut,
      "merged_native_libs",
      "release",
      "mergeReleaseNativeLibs",
      "out",
      "lib",
      "arm64-v8a",
      "libffmpeg.so",
    ),
  ];
  const cxxDir = join(referenceOut, "cxx", "RelWithDebInfo");
  if (existsSync(cxxDir)) {
    for (const name of readdirSync(cxxDir).sort().reverse()) {
      candidates.push(join(cxxDir, name, "obj", "arm64-v8a", "libffmpeg.so"));
    }
  }
  return candidates.find((p) => existsSync(p));
}

const ffmpegDest = join(destDir, "libffmpeg.so");
const ffmpegSrc = findFfmpegSo();
if (!ffmpegSrc) {
  console.warn(
    "[android:lib] warning: libffmpeg.so not found; set KRKR_FFMPEG_SO or place it in vendor/ffmpeg/arm64-v8a",
  );
} else if (ffmpegSrc === ffmpegDest) {
  const sizeMb = (statSync(ffmpegDest).size / 1024 / 1024).toFixed(1);
  console.log(`[android:lib] libffmpeg.so already in jniLibs (${sizeMb} MB)`);
} else {
  copyFileSync(ffmpegSrc, ffmpegDest);
  const strip = join(toolchain, process.platform === "win32" ? "llvm-strip.exe" : "llvm-strip");
  if (!ffmpegSrc.includes("stripped_native_libs") && !process.env.KRKR_FFMPEG_NO_STRIP && existsSync(strip)) {
    const stripped = spawnSync(strip, ["--strip-unneeded", ffmpegDest], { stdio: "inherit" });
    if (stripped.status !== 0) {
      console.warn(`[android:lib] warning: llvm-strip failed for ${ffmpegDest}`);
    }
  }
  const sizeMb = (statSync(ffmpegDest).size / 1024 / 1024).toFixed(1);
  console.log(`[android:lib] packaged libffmpeg.so from ${ffmpegSrc} (${sizeMb} MB)`);
}
