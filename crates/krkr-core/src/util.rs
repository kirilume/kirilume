//! Small platform shims shared by the engine.
//!
//! On wasm32 there is no wall clock in `std`, no console output and no
//! sleeping; the JS host (worker) provides `performance.now()` and a log
//! sink through the `krkr_opfs` import module (see `krkr-vfs::opfs`).

use std::time::Duration;

#[cfg(not(target_arch = "wasm32"))]
pub use std::time::Instant;

/// wasm32 clock backed by the JS host `performance.now()`.
#[cfg(target_arch = "wasm32")]
#[derive(Clone, Copy)]
pub struct Instant(f64);

#[cfg(target_arch = "wasm32")]
impl Instant {
    pub fn now() -> Self {
        Self(krkr_vfs::opfs::js_now_ms())
    }

    pub fn elapsed(&self) -> Duration {
        let ms = (krkr_vfs::opfs::js_now_ms() - self.0).max(0.0);
        Duration::from_secs_f64(ms / 1000.0)
    }

    pub fn duration_since(&self, earlier: Instant) -> Duration {
        let ms = (self.0 - earlier.0).max(0.0);
        Duration::from_secs_f64(ms / 1000.0)
    }
}

#[cfg(target_arch = "wasm32")]
impl std::ops::Add<Duration> for Instant {
    type Output = Instant;

    fn add(self, d: Duration) -> Instant {
        Instant(self.0 + d.as_secs_f64() * 1000.0)
    }
}

#[cfg(target_arch = "wasm32")]
impl PartialEq for Instant {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

#[cfg(target_arch = "wasm32")]
impl PartialOrd for Instant {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        self.0.partial_cmp(&other.0)
    }
}

/// Wall-clock time since the Unix epoch (SystemTime is unsupported on wasm32;
/// the JS host supplies ).
#[cfg(not(target_arch = "wasm32"))]
pub fn unix_now() -> Duration {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
}

/// Wall-clock time since the Unix epoch (SystemTime is unsupported on wasm32;
/// the JS host supplies ).
#[cfg(target_arch = "wasm32")]
pub fn unix_now() -> Duration {
    Duration::from_secs_f64(krkr_vfs::opfs::js_unix_ms() / 1000.0)
}

/// Print a boot/info log line (console on native, JS host log on wasm).
#[cfg(not(target_arch = "wasm32"))]
pub fn log_line(msg: &str) {
    println!("{}", msg);
}

/// Print a boot/info log line (console on native, JS host log on wasm).
#[cfg(target_arch = "wasm32")]
pub fn log_line(msg: &str) {
    krkr_vfs::opfs::js_log(msg);
}

/// Sleep for `ms` milliseconds (no-op on wasm: the single-threaded browser
/// build must never block the worker).
#[cfg(not(target_arch = "wasm32"))]
pub fn sleep_ms(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// Sleep for `ms` milliseconds (no-op on wasm: the single-threaded browser
/// build must never block the worker).
#[cfg(target_arch = "wasm32")]
pub fn sleep_ms(_ms: u64) {}
