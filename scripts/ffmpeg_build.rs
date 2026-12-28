// Shared Cargo build-script helper: copy ffmpeg.dll next to Windows binaries.
fn copy_ffmpeg_to_target() {
    use std::fs;
    use std::path::PathBuf;

    println!("cargo:rerun-if-changed=../../scripts/ffmpeg_build.rs");
    println!("cargo:rerun-if-env-changed=KRKR_FFMPEG_DLL");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(p) = std::env::var("KRKR_FFMPEG_DLL") {
        if !p.is_empty() {
            candidates.push(PathBuf::from(p));
        }
    }
    candidates.push(manifest.join("ffmpeg.dll"));
    candidates.push(manifest.join("../../ffmpeg.dll"));
    candidates.push(manifest.join("../../vendor/ffmpeg/ffmpeg.dll"));
    candidates.push(manifest.join("../../../NimbusVN/out/windows/Release/ffmpeg.dll"));
    let Some(src) = candidates.into_iter().find(|p| p.is_file()) else {
        println!("cargo:warning=ffmpeg.dll not found (set KRKR_FFMPEG_DLL or place ffmpeg.dll at workspace root)");
        return;
    };
    println!("cargo:rerun-if-changed={}", src.display());
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    // OUT_DIR lives under <target>/<profile>/build/...; newer cargo (1.101+)
    // nests it deeper than the old build/<pkg>-<hash>/out layout, so locate
    // the nearest "build" ancestor and take its parent instead of a fixed depth.
    let Some(profile_dir) = out_dir
        .ancestors()
        .find(|p| p.file_name() == Some(std::ffi::OsStr::new("build")))
        .and_then(|p| p.parent())
    else {
        return;
    };
    let dst = profile_dir.join("ffmpeg.dll");
    let up_to_date = match (fs::metadata(&src), fs::metadata(&dst)) {
        (Ok(s), Ok(d)) => {
            s.len() == d.len()
                && match (s.modified().ok(), d.modified().ok()) {
                    (Some(sm), Some(dm)) => dm >= sm,
                    _ => false,
                }
        }
        _ => false,
    };
    if up_to_date {
        return;
    }
    match fs::copy(&src, &dst) {
        Ok(_) => println!("cargo:warning=copied ffmpeg.dll -> {}", dst.display()),
        Err(e) => println!("cargo:warning=failed to copy ffmpeg.dll: {}", e),
    }
}
