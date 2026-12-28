#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
fn main() {
    kirilume_ui::run();
}

#[cfg(any(target_os = "android", target_arch = "wasm32"))]
fn main() {}
