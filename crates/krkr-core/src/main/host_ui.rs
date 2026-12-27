//! Host-provided interactive UI: message box, input box and popup menu.
//!
//! TJS natives that correspond to OS dialogs (`System.inform`,
//! `System.inputString`, `MenuItem.popup` and the host-triggered in-game
//! menu) forward to the [`HostUi`] implementation registered by the host
//! process through [`set_host_ui`]. Without a registered host UI (or in
//! headless AutoTest / offscreen runs) the callers keep their
//! non-interactive defaults so scripts stay deterministic.

use std::sync::OnceLock;

use tjs2::Vm;

/// One entry of a menu passed to [`HostUi::popup_menu`].
#[derive(Clone, Debug)]
pub struct HostMenuItem {
    /// Identifier reported back by `popup_menu` when the item is chosen
    /// (`0` for separators and submenu parents).
    pub id: i64,
    pub caption: String,
    pub checked: bool,
    pub enabled: bool,
    pub separator: bool,
    pub children: Vec<HostMenuItem>,
}

/// Per-call context supplied by the engine.
#[derive(Clone, Copy, Debug, Default)]
pub struct HostUiCtx {
    /// Native window handle of the game window (HWND on Windows), when known.
    pub hwnd: Option<isize>,
}

/// Host-provided modal UI. Implementations block until the user answers.
pub trait HostUi: Send + Sync {
    /// Message box. Returns the 0-based index of the clicked button (`0`
    /// when closed without choosing).
    fn message_box(&self, ctx: &HostUiCtx, caption: &str, text: &str, buttons: &[String]) -> i64;

    /// Text input box. Returns the edited text when accepted, `None` when
    /// cancelled or closed.
    fn input_box(
        &self,
        ctx: &HostUiCtx,
        caption: &str,
        prompt: &str,
        initial: &str,
    ) -> Option<String>;

    /// Popup menu at window client coordinates `(x, y)`. Returns the `id` of
    /// the chosen item, or `None` when dismissed.
    fn popup_menu(
        &self,
        ctx: &HostUiCtx,
        x: i64,
        y: i64,
        items: &[HostMenuItem],
    ) -> Option<i64>;
}

static HOST_UI: OnceLock<Box<dyn HostUi>> = OnceLock::new();

/// Registers the host UI implementation (first call wins).
pub fn set_host_ui(ui: Box<dyn HostUi>) {
    let _ = HOST_UI.set(ui);
}

/// The registered host UI implementation, if any.
pub fn host_ui() -> Option<&'static dyn HostUi> {
    HOST_UI.get().map(|b| b.as_ref())
}

/// AutoTest / offscreen / harness runs suppress interactive dialogs (mirrors
/// the reference host's `set_interactive_dialogs_enabled(false)`).
pub fn interactive_dialogs_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let flag = |name: &str| {
            std::env::var(name).ok().map(|v| {
                let s = v.trim().to_ascii_lowercase();
                !(s.is_empty() || s == "0" || s == "false" || s == "no")
            })
        };
        if flag("KRKR_RS_AUTOTEST").unwrap_or(false) || flag("KRKR_RS_OFFSCREEN").unwrap_or(false) {
            return false;
        }
        !std::env::var("KRKR_RS_AT_HARNESS")
            .map(|v| !v.is_empty())
            .unwrap_or(false)
    })
}

/// Active host UI for a VM call plus its window context, or `None` when no
/// host UI is registered or interactive dialogs are suppressed.
pub fn active_host_ui(vm: &Vm) -> Option<(&'static dyn HostUi, HostUiCtx)> {
    if !interactive_dialogs_enabled() {
        return None;
    }
    let ui = host_ui()?;
    let hwnd = crate::main::host::host_handle(vm).and_then(|h| h.borrow().hwnd);
    Some((ui, HostUiCtx { hwnd }))
}
