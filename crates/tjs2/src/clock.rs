//! Wall-clock time for the built-in `Date` and `Math.random`.
//!
//! Native builds read the OS clock. wasm32-unknown-unknown has no `std::time`
//! clock (it panics), so the embedding host installs one at startup through
//! [`set_clock_ms`].

/// Milliseconds since the Unix epoch.
#[cfg(not(target_arch = "wasm32"))]
pub fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as f64 / 1_000_000.0)
        .unwrap_or(0.0)
}

#[cfg(target_arch = "wasm32")]
static CLOCK_MS: std::sync::OnceLock<fn() -> f64> = std::sync::OnceLock::new();

/// Install the host wall-clock source (milliseconds since the Unix epoch).
#[cfg(target_arch = "wasm32")]
pub fn set_clock_ms(clock: fn() -> f64) {
    let _ = CLOCK_MS.set(clock);
}

/// Milliseconds since the Unix epoch (0 until the host installs a clock).
#[cfg(target_arch = "wasm32")]
pub fn now_ms() -> f64 {
    CLOCK_MS.get().copied().map(|f| f()).unwrap_or(0.0)
}
