//! Rust port of the original internal `windowEx.dll` plugin
//! (`plugins/windowEx.cpp`): extra members attached to `Window`, `MenuItem`,
//! `Pad`, `System`, `Scripts` and `Debug.console`.
//!
//! The reference plugin is intentionally light on Windows behaviour: most of
//! its Window raw callbacks are empty stubs that simply return `TJS_S_OK`.
//! The parts with real behaviour are window/client rect queries, the
//! `WM_*` notification number/name cache (`Window.getNotificationNum` /
//! `getNotificationName`) and the monitor/system stubs.

use krkr_core::main::host::host_handle;
use krkr_core::main::{PluginContext, PluginDef};
use tjs2::{ops, MemberFlags, NativeMemberDef, NativeMemberKind, ObjId, TjsThrow, Value, Vm};

fn noop(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}
fn set_noop(_vm: &mut Vm, _this: ObjId, _val: Value) -> Result<(), TjsThrow> {
    Ok(())
}
fn get_void(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}
fn get_false(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(false))
}

macro_rules! const_getter {
    ($name:ident, $value:expr) => {
        fn $name(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
            Ok(Value::Integer($value))
        }
    };
}

// HT* hit-test constants (masked to 16 bits like the reference).
const_getter!(c_ncht_error, (-2i64) & 0xFFFF);
const_getter!(c_ncht_transparent, (-1i64) & 0xFFFF);
const_getter!(c_ncht_nowhere, 0);
const_getter!(c_ncht_client, 1);
const_getter!(c_ncht_caption, 2);
const_getter!(c_ncht_sysmenu, 3);
const_getter!(c_ncht_size, 4);
const_getter!(c_ncht_growbox, 4);
const_getter!(c_ncht_menu, 5);
const_getter!(c_ncht_hscroll, 6);
const_getter!(c_ncht_vscroll, 7);
const_getter!(c_ncht_minbutton, 8);
const_getter!(c_ncht_reduce, 8);
const_getter!(c_ncht_maxbutton, 9);
const_getter!(c_ncht_zoom, 9);
const_getter!(c_ncht_left, 10);
const_getter!(c_ncht_right, 11);
const_getter!(c_ncht_top, 12);
const_getter!(c_ncht_topleft, 13);
const_getter!(c_ncht_topright, 14);
const_getter!(c_ncht_bottom, 15);
const_getter!(c_ncht_bottomleft, 16);
const_getter!(c_ncht_bottomright, 17);
const_getter!(c_ncht_border, 18);

// Menu item bitmap pseudo-handles (HBMMENU_*).
const_getter!(c_bi_system, 1);
const_getter!(c_bi_restore, 2);
const_getter!(c_bi_minimize, 3);
const_getter!(c_bi_close, 5);
const_getter!(c_bi_close_disabled, 6);
const_getter!(c_bi_minimize_disabled, 7);
const_getter!(c_bi_popup_close, 8);
const_getter!(c_bi_popup_restore, 9);
const_getter!(c_bi_popup_maximize, 10);
const_getter!(c_bi_popup_minimize, 11);

/// `WM_*` name/value table in the exact order used by the reference
/// `_getNotificationVariant` macro (later duplicate entries overwrite earlier
/// ones for the reverse number -> name mapping).
const WM_TABLE: &[(&str, i64)] = &[
    ("NULL", 0x0000),
    ("CREATE", 0x0001),
    ("DESTROY", 0x0002),
    ("MOVE", 0x0003),
    ("SIZE", 0x0005),
    ("ACTIVATE", 0x0006),
    ("SETFOCUS", 0x0007),
    ("KILLFOCUS", 0x0008),
    ("ENABLE", 0x000A),
    ("SETREDRAW", 0x000B),
    ("SETTEXT", 0x000C),
    ("GETTEXT", 0x000D),
    ("GETTEXTLENGTH", 0x000E),
    ("PAINT", 0x000F),
    ("CLOSE", 0x0010),
    ("QUERYENDSESSION", 0x0011),
    ("QUERYOPEN", 0x0013),
    ("ENDSESSION", 0x0016),
    ("QUIT", 0x0012),
    ("ERASEBKGND", 0x0014),
    ("SYSCOLORCHANGE", 0x0015),
    ("SHOWWINDOW", 0x0018),
    ("CTLCOLOR", 0x0019),
    ("WININICHANGE", 0x001A),
    ("SETTINGCHANGE", 0x001A),
    ("DEVMODECHANGE", 0x001B),
    ("ACTIVATEAPP", 0x001C),
    ("FONTCHANGE", 0x001D),
    ("TIMECHANGE", 0x001E),
    ("CANCELMODE", 0x001F),
    ("SETCURSOR", 0x0020),
    ("MOUSEACTIVATE", 0x0021),
    ("CHILDACTIVATE", 0x0022),
    ("QUEUESYNC", 0x0023),
    ("GETMINMAXINFO", 0x0024),
    ("PAINTICON", 0x0026),
    ("ICONERASEBKGND", 0x0027),
    ("NEXTDLGCTL", 0x0028),
    ("SPOOLERSTATUS", 0x002A),
    ("DRAWITEM", 0x002B),
    ("MEASUREITEM", 0x002C),
    ("DELETEITEM", 0x002D),
    ("VKEYTOITEM", 0x002E),
    ("CHARTOITEM", 0x002F),
    ("SETFONT", 0x0030),
    ("GETFONT", 0x0031),
    ("SETHOTKEY", 0x0032),
    ("GETHOTKEY", 0x0033),
    ("QUERYDRAGICON", 0x0037),
    ("COMPAREITEM", 0x0039),
    ("GETOBJECT", 0x003D),
    ("COMPACTING", 0x0041),
    ("COMMNOTIFY", 0x0044),
    ("WINDOWPOSCHANGING", 0x0046),
    ("WINDOWPOSCHANGED", 0x0047),
    ("POWER", 0x0048),
    ("COPYDATA", 0x004A),
    ("CANCELJOURNAL", 0x004B),
    ("NOTIFY", 0x004E),
    ("INPUTLANGCHANGEREQUEST", 0x0050),
    ("INPUTLANGCHANGE", 0x0051),
    ("TCARD", 0x0052),
    ("HELP", 0x0053),
    ("USERCHANGED", 0x0054),
    ("NOTIFYFORMAT", 0x0055),
    ("CONTEXTMENU", 0x007B),
    ("STYLECHANGING", 0x007C),
    ("STYLECHANGED", 0x007D),
    ("DISPLAYCHANGE", 0x007E),
    ("GETICON", 0x007F),
    ("SETICON", 0x0080),
    ("NCCREATE", 0x0081),
    ("NCDESTROY", 0x0082),
    ("NCCALCSIZE", 0x0083),
    ("NCHITTEST", 0x0084),
    ("NCPAINT", 0x0085),
    ("NCACTIVATE", 0x0086),
    ("GETDLGCODE", 0x0087),
    ("SYNCPAINT", 0x0088),
    ("NCMOUSEMOVE", 0x00A0),
    ("NCLBUTTONDOWN", 0x00A1),
    ("NCLBUTTONUP", 0x00A2),
    ("NCLBUTTONDBLCLK", 0x00A3),
    ("NCRBUTTONDOWN", 0x00A4),
    ("NCRBUTTONUP", 0x00A5),
    ("NCRBUTTONDBLCLK", 0x00A6),
    ("NCMBUTTONDOWN", 0x00A7),
    ("NCMBUTTONUP", 0x00A8),
    ("NCMBUTTONDBLCLK", 0x00A9),
    ("NCXBUTTONDOWN", 0x00AB),
    ("NCXBUTTONUP", 0x00AC),
    ("NCXBUTTONDBLCLK", 0x00AD),
    ("INPUT_DEVICE_CHANGE", 0x00FE),
    ("INPUT", 0x00FF),
    ("KEYFIRST", 0x0100),
    ("KEYDOWN", 0x0100),
    ("KEYUP", 0x0101),
    ("CHAR", 0x0102),
    ("DEADCHAR", 0x0103),
    ("SYSKEYDOWN", 0x0104),
    ("SYSKEYUP", 0x0105),
    ("SYSCHAR", 0x0106),
    ("SYSDEADCHAR", 0x0107),
    ("UNICHAR", 0x0109),
    ("KEYLAST", 0x0109),
    ("IME_STARTCOMPOSITION", 0x010D),
    ("IME_ENDCOMPOSITION", 0x010E),
    ("IME_COMPOSITION", 0x010F),
    ("IME_KEYLAST", 0x010F),
    ("INITDIALOG", 0x0110),
    ("COMMAND", 0x0111),
    ("SYSCOMMAND", 0x0112),
    ("TIMER", 0x0113),
    ("HSCROLL", 0x0114),
    ("VSCROLL", 0x0115),
    ("INITMENU", 0x0116),
    ("INITMENUPOPUP", 0x0117),
    ("MENUSELECT", 0x011F),
    ("MENUCHAR", 0x0120),
    ("ENTERIDLE", 0x0121),
    ("MENURBUTTONUP", 0x0122),
    ("MENUDRAG", 0x0123),
    ("MENUGETOBJECT", 0x0124),
    ("UNINITMENUPOPUP", 0x0125),
    ("MENUCOMMAND", 0x0126),
    ("CHANGEUISTATE", 0x0127),
    ("UPDATEUISTATE", 0x0128),
    ("QUERYUISTATE", 0x0129),
    ("CTLCOLORMSGBOX", 0x0132),
    ("CTLCOLOREDIT", 0x0133),
    ("CTLCOLORLISTBOX", 0x0134),
    ("CTLCOLORBTN", 0x0135),
    ("CTLCOLORDLG", 0x0136),
    ("CTLCOLORSCROLLBAR", 0x0137),
    ("CTLCOLORSTATIC", 0x0138),
    ("MOUSEFIRST", 0x0200),
    ("MOUSEMOVE", 0x0200),
    ("LBUTTONDOWN", 0x0201),
    ("LBUTTONUP", 0x0202),
    ("LBUTTONDBLCLK", 0x0203),
    ("RBUTTONDOWN", 0x0204),
    ("RBUTTONUP", 0x0205),
    ("RBUTTONDBLCLK", 0x0206),
    ("MBUTTONDOWN", 0x0207),
    ("MBUTTONUP", 0x0208),
    ("MBUTTONDBLCLK", 0x0209),
    ("MOUSEWHEEL", 0x020A),
    ("XBUTTONDOWN", 0x020B),
    ("XBUTTONUP", 0x020C),
    ("XBUTTONDBLCLK", 0x020D),
    ("MOUSEHWHEEL", 0x020E),
    ("MOUSELAST", 0x020E),
    ("PARENTNOTIFY", 0x0210),
    ("ENTERMENULOOP", 0x0211),
    ("EXITMENULOOP", 0x0212),
    ("NEXTMENU", 0x0213),
    ("SIZING", 0x0214),
    ("CAPTURECHANGED", 0x0215),
    ("MOVING", 0x0216),
    ("POWERBROADCAST", 0x0218),
    ("DEVICECHANGE", 0x0219),
    ("MDICREATE", 0x0220),
    ("MDIDESTROY", 0x0221),
    ("MDIACTIVATE", 0x0222),
    ("MDIRESTORE", 0x0223),
    ("MDINEXT", 0x0224),
    ("MDIMAXIMIZE", 0x0225),
    ("MDITILE", 0x0226),
    ("MDICASCADE", 0x0227),
    ("MDIICONARRANGE", 0x0228),
    ("MDIGETACTIVE", 0x0229),
    ("MDISETMENU", 0x0230),
    ("ENTERSIZEMOVE", 0x0231),
    ("EXITSIZEMOVE", 0x0232),
    ("DROPFILES", 0x0233),
    ("MDIREFRESHMENU", 0x0234),
    ("IME_SETCONTEXT", 0x0281),
    ("IME_NOTIFY", 0x0282),
    ("IME_CONTROL", 0x0283),
    ("IME_COMPOSITIONFULL", 0x0284),
    ("IME_SELECT", 0x0285),
    ("IME_CHAR", 0x0286),
    ("IME_REQUEST", 0x0288),
    ("IME_KEYDOWN", 0x0290),
    ("IME_KEYUP", 0x0291),
    ("MOUSEHOVER", 0x02A1),
    ("MOUSELEAVE", 0x02A3),
    ("NCMOUSEHOVER", 0x02A0),
    ("NCMOUSELEAVE", 0x02A2),
    ("WTSSESSION_CHANGE", 0x02B1),
    ("TABLET_FIRST", 0x02c0),
    ("TABLET_LAST", 0x02df),
    ("CUT", 0x0300),
    ("COPY", 0x0301),
    ("PASTE", 0x0302),
    ("CLEAR", 0x0303),
    ("UNDO", 0x0304),
    ("RENDERFORMAT", 0x0305),
    ("RENDERALLFORMATS", 0x0306),
    ("DESTROYCLIPBOARD", 0x0307),
    ("DRAWCLIPBOARD", 0x0308),
    ("PAINTCLIPBOARD", 0x0309),
    ("VSCROLLCLIPBOARD", 0x030A),
    ("SIZECLIPBOARD", 0x030B),
    ("ASKCBFORMATNAME", 0x030C),
    ("CHANGECBCHAIN", 0x030D),
    ("HSCROLLCLIPBOARD", 0x030E),
    ("QUERYNEWPALETTE", 0x030F),
    ("PALETTEISCHANGING", 0x0310),
    ("PALETTECHANGED", 0x0311),
    ("HOTKEY", 0x0312),
    ("PRINT", 0x0317),
    ("PRINTCLIENT", 0x0318),
    ("APPCOMMAND", 0x0319),
    ("THEMECHANGED", 0x031A),
    ("CLIPBOARDUPDATE", 0x031D),
    ("DWMCOMPOSITIONCHANGED", 0x031E),
    ("DWMNCRENDERINGCHANGED", 0x031F),
    ("DWMCOLORIZATIONCOLORCHANGED", 0x0320),
    ("DWMWINDOWMAXIMIZEDCHANGE", 0x0321),
    ("GETTITLEBARINFOEX", 0x033F),
    ("HANDHELDFIRST", 0x0358),
    ("HANDHELDLAST", 0x035F),
    ("AFXFIRST", 0x0360),
    ("AFXLAST", 0x037F),
    ("PENWINFIRST", 0x0380),
    ("PENWINLAST", 0x038F),
];

fn ensure_notifications(vm: &mut Vm) -> Result<Option<ObjId>, TjsThrow> {
    let window = vm.get_global("Window");
    let Value::Object(window_id) = window else {
        return Ok(None);
    };
    let existing = vm.get_prop_value(&Value::Object(window_id), "_Notifications")?;
    if let Value::Object(id) = existing {
        return Ok(Some(id));
    }
    let dict = tjs2::new_dictionary(vm);
    let Value::Object(dict_id) = dict else {
        return Ok(None);
    };
    for (name, value) in WM_TABLE {
        vm.put_prop(dict_id, name, Value::Integer(*value));
        vm.put_prop(dict_id, &value.to_string(), Value::string(*name));
    }
    vm.put_prop(window_id, "_Notifications", Value::Object(dict_id));
    Ok(Some(dict_id))
}

fn wx_get_notification_num(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let key = args.first().map(ops::to_string).unwrap_or_default();
    let Some(dict) = ensure_notifications(vm)? else {
        return Err(TjsThrow::error("cache setup failed."));
    };
    let v = vm.get_prop_value(&Value::Object(dict), &key)?;
    if v.is_void() {
        Ok(Value::Integer(-1))
    } else {
        Ok(Value::Integer(ops::to_integer(&v)))
    }
}

fn wx_get_notification_name(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let num = args.first().map(ops::to_integer).unwrap_or(-1);
    let Some(dict) = ensure_notifications(vm)? else {
        return Err(TjsThrow::error("cache setup failed."));
    };
    let v = vm.get_prop_value(&Value::Object(dict), &num.to_string())?;
    if v.is_void() {
        Ok(Value::string(""))
    } else {
        Ok(Value::string(ops::to_string(&v)))
    }
}

fn window_rect(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let read = |vm: &mut Vm, name: &str| -> i64 {
        vm.get_prop_value(&Value::Object(this), name)
            .ok()
            .filter(|v| !v.is_void())
            .map(|v| ops::to_integer(&v))
            .unwrap_or(0)
    };
    let mut left = read(vm, "left");
    let mut top = read(vm, "top");
    let mut width = read(vm, "width");
    let mut height = read(vm, "height");
    if width == 0 && height == 0 {
        if let Some(h) = host_handle(vm) {
            let hb = h.borrow();
            if let Some(win) = hb.main_window {
                drop(hb);
                if let Ok(st) = vm.native_state::<krkr_core::classes::window::WindowState>(win) {
                    left = st.left;
                    top = st.top;
                    width = st.width;
                    height = st.height;
                }
            } else {
                width = hb.screen_width;
                height = hb.screen_height;
            }
        }
    }
    let dict = tjs2::new_dictionary(vm);
    if let Value::Object(id) = dict {
        vm.put_prop(id, "x", Value::Integer(left));
        vm.put_prop(id, "y", Value::Integer(top));
        vm.put_prop(id, "w", Value::Integer(width));
        vm.put_prop(id, "h", Value::Integer(height));
    }
    Ok(dict)
}

fn wx_get_window_rect(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    window_rect(vm, this)
}

fn wx_get_client_rect(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    window_rect(vm, this)
}

// ---------------------------------------------------------------------------
// System extensions
// ---------------------------------------------------------------------------

fn display_metrics(vm: &mut Vm) -> (i64, i64) {
    if let Some(h) = host_handle(vm) {
        let hb = h.borrow();
        if hb.screen_width > 0 && hb.screen_height > 0 {
            return (hb.screen_width, hb.screen_height);
        }
        if let Some((w, hh)) = hb.window_px {
            return (w as i64, hh as i64);
        }
    }
    (1920, 1080)
}

fn sys_get_display_monitors(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let (w, h) = display_metrics(vm);
    let dict = tjs2::new_dictionary(vm);
    if let Value::Object(id) = dict {
        vm.put_prop(id, "x", Value::Integer(0));
        vm.put_prop(id, "y", Value::Integer(0));
        vm.put_prop(id, "w", Value::Integer(w));
        vm.put_prop(id, "h", Value::Integer(h));
        vm.put_prop(id, "primary", Value::Integer(1));
    }
    Ok(tjs2::new_array(vm, vec![dict]))
}

fn sys_get_monitor_info(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let (w, h) = display_metrics(vm);
    let monitor = tjs2::new_dictionary(vm);
    if let Value::Object(id) = monitor {
        vm.put_prop(id, "x", Value::Integer(0));
        vm.put_prop(id, "y", Value::Integer(0));
        vm.put_prop(id, "w", Value::Integer(w));
        vm.put_prop(id, "h", Value::Integer(h));
    }
    let work = tjs2::new_dictionary(vm);
    if let Value::Object(id) = work {
        vm.put_prop(id, "x", Value::Integer(0));
        vm.put_prop(id, "y", Value::Integer(0));
        vm.put_prop(id, "w", Value::Integer(w));
        vm.put_prop(id, "h", Value::Integer(h));
    }
    let dict = tjs2::new_dictionary(vm);
    if let Value::Object(id) = dict {
        vm.put_prop(id, "monitor", monitor);
        vm.put_prop(id, "work", work);
    }
    Ok(dict)
}

fn sys_set_iconic_preview(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::bool(true))
}
fn sys_get_double_click_time(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0))
}
fn sys_set_dpi_awareness(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0))
}
fn sys_map_virtual_key(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0))
}
fn sys_is_breathing(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::bool(false))
}
fn sys_get_about_string(vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let s = host_handle(vm)
        .map(|h| {
            let hb = h.borrow();
            let mut s = hb.version_information.clone();
            if !hb.important_logs.is_empty() {
                s.push_str(&hb.important_logs);
            }
            s
        })
        .unwrap_or_default();
    Ok(Value::string(s))
}
fn sys_get_cpu_type(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0))
}

// ---------------------------------------------------------------------------
// Scripts / Debug.console extensions
// ---------------------------------------------------------------------------

fn scripts_set_eval_error_log(vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let v = args.first().map(ops::truthy).unwrap_or(false);
    let mut prev = true;
    if let Some(h) = host_handle(vm) {
        let mut hb = h.borrow_mut();
        prev = hb.scripts_eval_error_log;
        hb.scripts_eval_error_log = v;
    }
    Ok(Value::bool(prev))
}

// ---------------------------------------------------------------------------
// Member tables
// ---------------------------------------------------------------------------

const WINDOWEX_MEMBERS: &[NativeMemberDef] = &[
    // ncht* constants
    NativeMemberDef { name: "nchtError", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_error), set: None } },
    NativeMemberDef { name: "nchtTransparent", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_transparent), set: None } },
    NativeMemberDef { name: "nchtNoWhere", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_nowhere), set: None } },
    NativeMemberDef { name: "nchtClient", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_client), set: None } },
    NativeMemberDef { name: "nchtCaption", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_caption), set: None } },
    NativeMemberDef { name: "nchtSysMenu", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_sysmenu), set: None } },
    NativeMemberDef { name: "nchtSize", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_size), set: None } },
    NativeMemberDef { name: "nchtGrowBox", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_growbox), set: None } },
    NativeMemberDef { name: "nchtMenu", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_menu), set: None } },
    NativeMemberDef { name: "nchtHScroll", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_hscroll), set: None } },
    NativeMemberDef { name: "nchtVScroll", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_vscroll), set: None } },
    NativeMemberDef { name: "nchtMinButton", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_minbutton), set: None } },
    NativeMemberDef { name: "nchtReduce", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_reduce), set: None } },
    NativeMemberDef { name: "nchtMaxButton", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_maxbutton), set: None } },
    NativeMemberDef { name: "nchtZoom", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_zoom), set: None } },
    NativeMemberDef { name: "nchtLeft", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_left), set: None } },
    NativeMemberDef { name: "nchtRight", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_right), set: None } },
    NativeMemberDef { name: "nchtTop", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_top), set: None } },
    NativeMemberDef { name: "nchtTopLeft", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_topleft), set: None } },
    NativeMemberDef { name: "nchtTopRight", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_topright), set: None } },
    NativeMemberDef { name: "nchtBottom", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_bottom), set: None } },
    NativeMemberDef { name: "nchtBottomLeft", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_bottomleft), set: None } },
    NativeMemberDef { name: "nchtBottomRight", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_bottomright), set: None } },
    NativeMemberDef { name: "nchtBorder", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_ncht_border), set: None } },
    // methods
    NativeMemberDef { name: "minimize", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "maximize", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "showRestore", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "focusMenuByKey", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "resetWindowIcon", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "setWindowIcon", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "getWindowRect", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(wx_get_window_rect) },
    NativeMemberDef { name: "getClientRect", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(wx_get_client_rect) },
    NativeMemberDef { name: "setClientRect", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "getNormalRect", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "setOverlayBitmap", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "resetExSystemMenu", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "ncHitTest", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "setMessageHook", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "bringTo", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "sendToBack", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "registerDeviceChange", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "registerHotKey", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "acquireImeControl", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "resetImeContext", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "setWindowCornerPreference", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "registerExEvent", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "getNotificationNum", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(wx_get_notification_num) },
    NativeMemberDef { name: "getNotificationName", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(wx_get_notification_name) },
    // properties
    NativeMemberDef { name: "maximizeBox", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(get_void), set: Some(set_noop) } },
    NativeMemberDef { name: "minimizeBox", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(get_void), set: Some(set_noop) } },
    NativeMemberDef { name: "maximized", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(get_false), set: Some(set_noop) } },
    NativeMemberDef { name: "minimized", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(get_false), set: Some(set_noop) } },
    NativeMemberDef { name: "disableResize", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(get_void), set: Some(set_noop) } },
    NativeMemberDef { name: "disableMove", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(get_void), set: Some(set_noop) } },
    NativeMemberDef { name: "exSystemMenu", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(get_void), set: Some(set_noop) } },
    NativeMemberDef { name: "enableNCMouseEvent", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(get_void), set: Some(set_noop) } },
];

const MENUITEMEX_MEMBERS: &[NativeMemberDef] = &[
    NativeMemberDef { name: "biSystem", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_bi_system), set: None } },
    NativeMemberDef { name: "biRestore", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_bi_restore), set: None } },
    NativeMemberDef { name: "biMinimize", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_bi_minimize), set: None } },
    NativeMemberDef { name: "biClose", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_bi_close), set: None } },
    NativeMemberDef { name: "biCloseDisabled", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_bi_close_disabled), set: None } },
    NativeMemberDef { name: "biMinimizeDisabled", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_bi_minimize_disabled), set: None } },
    NativeMemberDef { name: "biPopupClose", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_bi_popup_close), set: None } },
    NativeMemberDef { name: "biPopupRestore", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_bi_popup_restore), set: None } },
    NativeMemberDef { name: "biPopupMaximize", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_bi_popup_maximize), set: None } },
    NativeMemberDef { name: "biPopupMinimize", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(c_bi_popup_minimize), set: None } },
    NativeMemberDef { name: "rightJustify", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(get_zero), set: Some(set_noop) } },
    NativeMemberDef { name: "bmpItem", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(get_zero), set: Some(set_noop) } },
    NativeMemberDef { name: "bmpChecked", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(get_zero), set: Some(set_noop) } },
    NativeMemberDef { name: "bmpUnchecked", flags: MemberFlags::NONE, kind: NativeMemberKind::Property { get: Some(get_zero), set: Some(set_noop) } },
    NativeMemberDef { name: "popupEx", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
];

fn get_zero(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0))
}

const PADEX_MEMBERS: &[NativeMemberDef] = &[
    NativeMemberDef { name: "registerExEvent", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
];

const CONSOLEEX_MEMBERS: &[NativeMemberDef] = &[
    NativeMemberDef { name: "restoreMaximize", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "maximize", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "getPlacement", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "setPlacement", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "getRect", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "setPos", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "bringAfter", flags: MemberFlags::NONE, kind: NativeMemberKind::Method(noop) },
];

const SYSTEMEX_MEMBERS: &[NativeMemberDef] = &[
    NativeMemberDef { name: "getDisplayMonitors", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(sys_get_display_monitors) },
    NativeMemberDef { name: "getMonitorInfo", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(sys_get_monitor_info) },
    NativeMemberDef { name: "getCursorPos", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "setCursorPos", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "setClipCursor", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "getSystemMetrics", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "readEnvValue", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "expandEnvString", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "setApplicationIcon", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "setIconicPreview", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(sys_set_iconic_preview) },
    NativeMemberDef { name: "getDoubleClickTime", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(sys_get_double_click_time) },
    NativeMemberDef { name: "setDpiAwareness", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(sys_set_dpi_awareness) },
    NativeMemberDef { name: "findWindowEx", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "classLongPtr", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "loadCursor", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "mapVirtualKey", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(sys_map_virtual_key) },
    NativeMemberDef { name: "breathe", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(noop) },
    NativeMemberDef { name: "isBreathing", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(sys_is_breathing) },
    NativeMemberDef { name: "getAboutString", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(sys_get_about_string) },
    NativeMemberDef { name: "getCPUType", flags: MemberFlags::STATIC, kind: NativeMemberKind::Method(sys_get_cpu_type) },
];

const SCRIPTSEX_MEMBERS: &[NativeMemberDef] = &[NativeMemberDef {
    name: "setEvalErrorLog",
    flags: MemberFlags::STATIC,
    kind: NativeMemberKind::Method(scripts_set_eval_error_log),
}];

fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
    ctx.attach_native_members("Window", WINDOWEX_MEMBERS)?;
    ctx.attach_native_members("MenuItem", MENUITEMEX_MEMBERS)?;
    ctx.attach_native_members("Pad", PADEX_MEMBERS)?;
    ctx.attach_native_members("Console", CONSOLEEX_MEMBERS)?;
    ctx.attach_native_members("System", SYSTEMEX_MEMBERS)?;
    ctx.attach_native_members("Scripts", SCRIPTSEX_MEMBERS)?;
    Ok(())
}

pub static PLUGIN: PluginDef = PluginDef {
    name: "windowEx.dll",
    register,
    unregister: None,
};
