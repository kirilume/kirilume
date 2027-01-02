//! Text-field helpers shared by the launcher's input fields.
//!
//! On Android the launcher runs inside a `NativeActivity` whose window has no
//! editable view, so the system soft keyboard has nothing to compose text
//! into: plain key events reach the app, but IME composition (Chinese pinyin
//! candidates etc.) never does. `LauncherActivity` therefore hosts a tiny
//! hidden `EditText` that owns the real system IME. This module opens it when
//! an egui text field gains focus, mirrors the `EditText` contents back into
//! the focused `String`, and closes it again when focus leaves.
//!
//! Off Android everything here is a thin wrapper around `egui::TextEdit`.

use egui::Response;

/// Single-line text field whose contents stay in sync with the system IME
/// (Android soft keyboard bridge; plain `egui::TextEdit` elsewhere).
pub fn text_edit(
    ui: &mut egui::Ui,
    text: &mut String,
    configure: impl for<'a> FnOnce(egui::TextEdit<'a>) -> egui::TextEdit<'a>,
) -> Response {
    let resp = {
        let edit = configure(egui::TextEdit::singleline(&mut *text));
        ui.add(edit)
    };
    sync(ui.ctx(), &resp, text);
    resp
}

/// Call once at the end of every frame: closes the Android IME when the
/// focused field disappeared without a `lost_focus` event (e.g. its dialog
/// was closed).
pub fn end_frame(ctx: &egui::Context) {
    #[cfg(target_os = "android")]
    imp::end_frame(ctx);
    #[cfg(not(target_os = "android"))]
    let _ = ctx;
}

#[cfg(not(target_os = "android"))]
fn sync(_ctx: &egui::Context, _resp: &Response, _text: &mut String) {}

#[cfg(target_os = "android")]
fn sync(ctx: &egui::Context, resp: &Response, text: &mut String) {
    imp::sync(ctx, resp, text);
}

#[cfg(target_os = "android")]
mod imp {
    use super::*;

    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::Mutex;
    use std::time::Duration;

    struct Bridge {
        /// egui id of the field currently bridged to the Android `EditText`.
        active: Option<egui::Id>,
        /// Last text known to be present in the hidden `EditText`.
        mirrored: String,
    }

    static BRIDGE: Mutex<Bridge> = Mutex::new(Bridge {
        active: None,
        mirrored: String::new(),
    });
    /// Last `imeSeq` already processed from the hidden `EditText`.
    static SEEN_SEQ: AtomicI64 = AtomicI64::new(0);

    pub(super) fn sync(ctx: &egui::Context, resp: &Response, text: &mut String) {
        let id = resp.id;
        let mut br = BRIDGE.lock().unwrap();
        if resp.has_focus() {
            if br.active != Some(id) {
                // Field just gained focus: seed the hidden EditText with the
                // current contents and open the soft keyboard.
                crate::android_ime_show(text);
                SEEN_SEQ.store(crate::android_ime_seq(), Ordering::Release);
                br.active = Some(id);
                br.mirrored = text.clone();
            } else {
                if resp.clicked() {
                    // Re-open the keyboard if it was dismissed (Back / Done).
                    crate::android_ime_show(text);
                    SEEN_SEQ.store(crate::android_ime_seq(), Ordering::Release);
                    br.mirrored = text.clone();
                }
                let seq = crate::android_ime_seq();
                if seq != SEEN_SEQ.load(Ordering::Acquire) {
                    // The EditText changed (IME composition / commit, edit,
                    // deletion): mirror its full content into the field.
                    let (new_seq, java_text) = crate::android_ime_state();
                    SEEN_SEQ.store(new_seq, Ordering::Release);
                    if java_text != br.mirrored {
                        br.mirrored = java_text.clone();
                        if *text != java_text {
                            *text = java_text;
                            move_cursor_to_end(ctx, id, text);
                        }
                    }
                } else if *text != br.mirrored {
                    // Changed from the Rust side (preset chip, picker result,
                    // hardware key): push it into the EditText.
                    crate::android_ime_set_text(text);
                    br.mirrored = text.clone();
                    SEEN_SEQ.store(crate::android_ime_seq(), Ordering::Release);
                }
            }
            // IME commits write straight into the Java EditText, which does
            // not wake winit: keep polling while a field is focused.
            ctx.request_repaint_after(Duration::from_millis(50));
        } else if br.active == Some(id) {
            crate::android_ime_hide();
            br.active = None;
        }
    }

    pub(super) fn end_frame(ctx: &egui::Context) {
        let mut br = BRIDGE.lock().unwrap();
        if let Some(id) = br.active {
            if ctx.memory(|m| m.focused()) == Some(id) {
                // Keep frames coming so a vanished field is noticed promptly.
                ctx.request_repaint_after(Duration::from_millis(50));
            } else {
                crate::android_ime_hide();
                br.active = None;
            }
        }
    }

    fn move_cursor_to_end(ctx: &egui::Context, id: egui::Id, text: &str) {
        if let Some(mut state) = egui::text_edit::TextEditState::load(ctx, id) {
            let end = egui::text::CCursor::end_of_str(text);
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(end)));
            state.store(ctx, id);
        }
    }
}
