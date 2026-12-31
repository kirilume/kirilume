//! wasm32 host for the Kirikiri engine (wasm-bindgen exports).
//!
//! A browser worker (see `web/game-worker.js`) seeds the game files into
//! OPFS, installs the `globalThis.__krkr_opfs` import object, loads the
//! generated glue (`pkg/krkr_web.js`) and drives the engine:
//! 1. [`kirilume_web_init_gpu`] awaits WebGPU adapter/device creation; `true`
//!    enables the async GPU capture path (layer renderer + plugin GPU
//!    readback), `false` keeps software compositing.
//! 2. [`kirilume_web_boot`] registers the native plugins and boots the game
//!    headless (`EmbeddedGame::boot_on_vfs`) on the OPFS VFS, base `/game`.
//! 3. [`kirilume_web_tick`] advances timers/transitions/audio/video; when the
//!    canvas changed it renders the active window to an RGBA frame (awaiting
//!    the WebGPU `map_async` readback when the GPU path is active).
//! 4. [`kirilume_web_take_frame`] copies the last frame out for the canvas.
//! 5. [`kirilume_web_click`] injects a left click at canvas coordinates.

#[cfg(target_arch = "wasm32")]
mod host {
    use std::cell::RefCell;
    use std::path::Path;
    use std::sync::Arc;

    use krkr_core::main::EmbeddedGame;
    use krkr_core::util::log_line;
    use krkr_vfs::opfs::OpfsVfs;
    use krkr_vfs::{CachedVfs, Vfs};
    use wasm_bindgen::prelude::*;

    const BASE_DIR: &str = "/game";

    struct Frame {
        w: u32,
        h: u32,
        data: Vec<u8>,
        has_frame: bool,
    }

    // The wasm build is single-threaded: keep the game session and the last
    // rendered frame in thread-local cells (the engine objects are !Send).
    thread_local! {
        static GAME: RefCell<Option<EmbeddedGame>> = const { RefCell::new(None) };
        static FRAME: RefCell<Frame> = const {
            RefCell::new(Frame {
                w: 0,
                h: 0,
                data: Vec::new(),
                has_frame: false,
            })
        };
    }

    /// Create the shared WebGPU runtime (adapter + device). Returns `true`
    /// when GPU rendering is active, `false` to stay on the software path.
    #[wasm_bindgen]
    pub async fn kirilume_web_init_gpu() -> bool {
        match krkr_core::render::wgpu_ctx::init_global_async().await {
            Some(host) => {
                log_line(&format!(
                    "kirilume-web: WebGPU ready: {} ({})",
                    host.adapter_name(),
                    host.backend_name()
                ));
                true
            }
            None => {
                log_line("kirilume-web: WebGPU unavailable, using software rendering");
                false
            }
        }
    }

    /// Boot the game on OPFS (`/game`). Returns 0 on success.
    #[wasm_bindgen]
    pub fn kirilume_web_boot() -> i32 {
        std::panic::set_hook(Box::new(|info| {
            krkr_core::util::log_line(&format!("kirilume-web: PANIC: {info}"));
        }));
        krkr_plugin::register_plugins();
        let vfs: Arc<dyn Vfs> =
            Arc::new(CachedVfs::new(Arc::new(OpfsVfs::new()), 16 * 1024 * 1024));
        match EmbeddedGame::boot_on_vfs(Path::new(BASE_DIR), vfs) {
            Ok(game) => {
                GAME.with(|g| *g.borrow_mut() = Some(game));
                log_line("kirilume-web: boot ok");
                0
            }
            Err(e) => {
                log_line(&format!("kirilume-web: boot failed: {e}"));
                1
            }
        }
    }

    /// Advance one frame. Returns 1 when a new RGBA frame was rendered,
    /// 2 when the game asked to exit, 0 when nothing changed.
    #[wasm_bindgen]
    pub async fn kirilume_web_tick() -> i32 {
        // The engine is !Send: move it out of the thread-local across await
        // points instead of holding a RefMut guard.
        let Some(mut game) = GAME.with(|g| g.borrow_mut().take()) else {
            return -1;
        };
        let empty = FRAME.with(|f| !f.borrow().has_frame);
        let dirty = game.tick();
        let status = if game.exit_requested() {
            2
        } else if dirty || empty {
            let (w, h, buf) = game.render_rgba_async(dirty).await;
            FRAME.with(|f| {
                let mut frame = f.borrow_mut();
                frame.w = w;
                frame.h = h;
                frame.data = buf;
                frame.has_frame = true;
            });
            1
        } else {
            0
        };
        GAME.with(|g| *g.borrow_mut() = Some(game));
        status
    }

    /// Copy the last rendered frame out of wasm memory.
    #[wasm_bindgen]
    pub fn kirilume_web_take_frame() -> Option<Vec<u8>> {
        FRAME.with(|f| {
            let mut frame = f.borrow_mut();
            if frame.data.is_empty() {
                None
            } else {
                Some(std::mem::take(&mut frame.data))
            }
        })
    }

    #[wasm_bindgen]
    pub fn kirilume_web_frame_w() -> u32 {
        FRAME.with(|f| f.borrow().w)
    }

    #[wasm_bindgen]
    pub fn kirilume_web_frame_h() -> u32 {
        FRAME.with(|f| f.borrow().h)
    }

    /// Inject a left click at canvas (frame) coordinates.
    #[wasm_bindgen]
    pub fn kirilume_web_click(x: f64, y: f64) {
        let (x, y) = (x.round() as i64, y.round() as i64);
        GAME.with(|g| {
            if let Some(game) = g.borrow_mut().as_mut() {
                game.pointer_move(x, y);
                game.pointer_button_ex(0, true, false);
                game.pointer_button_ex(0, false, true);
            }
        });
    }

    #[wasm_bindgen]
    pub fn kirilume_web_shutdown() {
        GAME.with(|g| *g.borrow_mut() = None);
        krkr_core::render::wgpu_ctx::shutdown();
        FRAME.with(|f| {
            let mut frame = f.borrow_mut();
            frame.w = 0;
            frame.h = 0;
            frame.data.clear();
            frame.has_frame = false;
        });
    }
}

#[cfg(target_arch = "wasm32")]
pub use host::*;
