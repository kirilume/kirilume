//! `kirilume` — small CLI around the Rust krkr crates (Kirilume project).
//!
//! Subcommands:
//!   run <file.tjs>     compile + execute a TJS2 script
//!   check <dir|file>   compile-check TJS2 files in a directory tree
//!   image <file>       decode an image with krkr-image and print its geometry
//!   run-data <path>    run a KAG game from a directory or .xp3 archive
//!
//! For convenience, a game directory/`.xp3` path may also be passed directly
//! without the `run-data` subcommand (drag-and-drop onto the executable), and
//! launching with no arguments auto-detects `data.xp3` / `startup.tjs` in the
//! current or executable directory.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};




#[derive(Parser)]
#[command(name = "kirilume", version, about = "Kirilume — krkr Rust reimplementation toolkit")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Compile and run a TJS2 script file.
    Run {
        /// Path to a .tjs file.
        file: PathBuf,
        /// Print the completion value.
        #[arg(long)]
        print_result: bool,
    },
    /// Compile-check all .tjs files under a path (does not execute them).
    Check {
        /// File or directory to walk.
        path: PathBuf,
        /// Stop after this many errors (0 = unlimited).
        #[arg(long, default_value_t = 20)]
        max_errors: usize,
    },
    /// Decode an image (PNG/JPEG/BMP) and report geometry.
    Image { file: PathBuf },
    /// Run a KAG game from a data directory or XP3 archive.
    RunData {
        /// Directory containing startup.tjs (or data.xp3), or an .xp3 file.
        path: PathBuf,
    },
}

fn main() -> ExitCode {
    match std::thread::Builder::new()
        .name("krkr-main".to_string())
        .stack_size(64 * 1024 * 1024)
        .spawn(real_main)
    {
        Ok(t) => t.join().unwrap_or(ExitCode::FAILURE),
        Err(e) => {
            eprintln!("spawn main thread failed: {}", e);
            real_main()
        }
    }
}

fn real_main() -> ExitCode {
    krkr_plugin::register_plugins();
    let mut args: Vec<OsString> = std::env::args_os().collect();
    // Reference-compatible convenience switches: `-offscreen` / `-silent`
    // (also accepted with double dashes). AutoTest harness runs already
    // default to both; these flags make normal launches quiet/hidden too.
    let mut filtered: Vec<OsString> = Vec::with_capacity(args.len());
    if let Some(first) = args.first() {
        filtered.push(first.clone());
    }
    for a in args.iter().skip(1) {
        let s = a.to_string_lossy();
        match s.as_ref() {
            "-offscreen" | "--offscreen" => {
                std::env::set_var("KRKR_RS_OFFSCREEN", "1");
            }
            "-silent" | "--silent" => {
                std::env::set_var("KRKR_RS_SILENT", "1");
            }
            _ => filtered.push(a.clone()),
        }
    }
    args = filtered;
    if args.len() == 1 {
        if let Some(path) = auto_detect_game() {
            return run_data_exit(&path);
        }
    } else if args.len() >= 2 {
        let first = args[1].to_string_lossy();
        let is_subcommand = matches!(
            first.as_ref(),
            "run" | "check" | "image" | "run-data" | "help"
        ) || first.starts_with('-');
        if !is_subcommand {
            args.insert(1, OsString::from("run-data"));
        }
    }
    let cli = Cli::parse_from(args);
    match cli.cmd {
        Cmd::Run { file, print_result } => run_file(&file, print_result),
        Cmd::Check { path, max_errors } => check_path(&path, max_errors),
        Cmd::Image { file } => show_image(&file),
        Cmd::RunData { path } => run_data_exit(&path),
    }
}

fn run_data_exit(path: &Path) -> ExitCode {
    match krkr_core::main::run_game(path) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("kirilume: {}", e);
            ExitCode::from(1)
        }
    }
}

/// No-argument launch (double-click): look for the main archive (`data.xp3`
/// or whichever `*.xp3` holds `startup.tjs`) or a loose `startup.tjs` next
/// to the executable or in the current working directory.
fn auto_detect_game() -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            dirs.push(dir.to_path_buf());
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if !dirs.iter().any(|d| d == &cwd) {
            dirs.push(cwd);
        }
    }
    let vfs = krkr_core::filesystem::NativeVfs::new();
    for dir in &dirs {
        if let Some(main) = krkr_core::filesystem::storage::pick_main_archive(&vfs, dir) {
            return Some(main);
        }
    }
    for dir in &dirs {
        if dir.join("startup.tjs").is_file() {
            return Some(dir.clone());
        }
    }
    None
}

fn run_file(file: &Path, print_result: bool) -> ExitCode {
    let src = match std::fs::read_to_string(file) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cannot read {}: {}", file.display(), e);
            return ExitCode::from(2);
        }
    };
    let program = match tjs2::compile(&src) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{}: {}", file.display(), e);
            return ExitCode::from(1);
        }
    };
    let mut vm = tjs2::Vm::new(program);
    match vm.run() {
        Ok(v) => {
            if print_result && !matches!(v, tjs2::Value::Void) {
                println!("{}", v);
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("uncaught exception: {}", e);
            ExitCode::from(1)
        }
    }
}

fn collect_tjs(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                collect_tjs(&p, out);
            } else if p
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("tjs"))
                .unwrap_or(false)
            {
                out.push(p);
            }
        }
    }
}

fn check_path(path: &Path, max_errors: usize) -> ExitCode {
    let mut files = Vec::new();
    if path.is_dir() {
        collect_tjs(path, &mut files);
    } else {
        files.push(path.to_path_buf());
    }
    files.sort();
    let mut ok = 0usize;
    let mut fail = 0usize;
    let mut shown = 0usize;
    for f in &files {
        let src = match std::fs::read_to_string(f) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("{}: read error: {}", f.display(), e);
                fail += 1;
                continue;
            }
        };
        match tjs2::compile(&src) {
            Ok(_) => ok += 1,
            Err(e) => {
                fail += 1;
                if max_errors == 0 || shown < max_errors {
                    println!("FAIL {}: {}", f.display(), e);
                    shown += 1;
                }
            }
        }
    }
    println!(
        "check: {} ok, {} failed, {} total",
        ok,
        fail,
        files.len()
    );
    if fail == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn show_image(file: &Path) -> ExitCode {
    let bytes = match std::fs::read(file) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("cannot read {}: {}", file.display(), e);
            return ExitCode::from(2);
        }
    };
    match krkr_core::media::image::decode_image(&bytes) {
        Ok(img) => {
            println!("{}: {}x{} rgba ({} bytes)", file.display(), img.width, img.height, img.pixels.len());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{}: {}", file.display(), e);
            ExitCode::from(1)
        }
    }
}
