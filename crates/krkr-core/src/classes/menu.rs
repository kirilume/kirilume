//! MenuItem native class (window menu tree).

use tjs2::{native_class, ObjId, TjsThrow, Value, Vm};

use crate::classes::window::{invoke_action, WindowState};
use crate::main::host::{arg, arg_i64, arg_str};

#[derive(Clone)]
pub struct MenuItemState {
    pub window: Option<ObjId>,
    pub parent: Option<ObjId>,
    pub children: Vec<ObjId>,
    pub caption: String,
    pub checked: bool,
    pub enabled: bool,
    pub group: i64,
    pub radio: bool,
    pub shortcut: String,
    pub visible: bool,
    pub root: bool,
}

impl Default for MenuItemState {
    fn default() -> Self {
        MenuItemState {
            window: None,
            parent: None,
            children: Vec::new(),
            caption: String::new(),
            checked: false,
            enabled: true,
            group: 0,
            radio: false,
            shortcut: String::new(),
            visible: true,
            root: false,
        }
    }
}

impl tjs2::NativeState for MenuItemState {
    fn gc_children(&self, out: &mut Vec<ObjId>) {
        if let Some(w) = self.window {
            out.push(w);
        }
        if let Some(p) = self.parent {
            out.push(p);
        }
        out.extend(self.children.iter().copied());
    }
}

pub fn new_menu_item(vm: &mut Vm, window: ObjId, root: bool) -> Result<ObjId, TjsThrow> {
    let mut state = MenuItemState::default();
    state.window = Some(window);
    state.root = root;
    vm.new_native_instance(&MENU_ITEM_CLASS, Box::new(state))
}

fn menu_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let mut win: Option<ObjId> = None;
    let mut caption = String::new();
    if let Some(v) = args.first() {
        if let Some(id) = v.as_object() {
            if vm.native_state::<WindowState>(id).is_ok() {
                win = Some(id);
            }
        }
    }
    if args.len() >= 2 {
        caption = arg_str(args, 1);
    }
    {
        let mut st = vm.native_state_mut::<MenuItemState>(this)?;
        st.window = win;
        st.caption = caption;
    }
    Ok(Value::Void)
}

fn menu_noop(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Void)
}

fn menu_get_parent(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    match vm.native_state::<MenuItemState>(this)?.parent {
        Some(p) => Ok(Value::Object(p)),
        None => Ok(Value::Void),
    }
}

fn menu_get_children(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let kids = vm.native_state::<MenuItemState>(this)?.children.clone();
    Ok(tjs2::new_array(vm, kids.into_iter().map(Value::Object).collect()))
}

fn menu_get_caption(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::string(vm.native_state::<MenuItemState>(this)?.caption.clone()))
}
fn menu_set_caption(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<MenuItemState>(this)?.caption = tjs2::ops::to_string(&val);
    Ok(())
}

fn menu_get_checked(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<MenuItemState>(this)?.checked))
}
fn menu_set_checked(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let b = tjs2::ops::truthy(&val);
    let (parent, group, radio) = {
        let mut st = vm.native_state_mut::<MenuItemState>(this)?;
        st.checked = b;
        (st.parent, st.group, st.radio)
    };
    if b && radio {
        // uncheck siblings in the same group
        if let Some(pid) = parent {
            let siblings = vm
                .native_state::<MenuItemState>(pid)
                .map(|p| p.children.clone())
                .unwrap_or_default();
            for s in siblings {
                if s != this {
                    if let Ok(mut ss) = vm.native_state_mut::<MenuItemState>(s) {
                        if ss.group == group {
                            ss.checked = false;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn menu_get_enabled(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<MenuItemState>(this)?.enabled))
}
fn menu_set_enabled(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<MenuItemState>(this)?.enabled = tjs2::ops::truthy(&val);
    Ok(())
}

fn menu_get_group(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<MenuItemState>(this)?.group))
}
fn menu_set_group(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<MenuItemState>(this)?.group = tjs2::ops::to_integer(&val);
    Ok(())
}

fn menu_get_radio(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<MenuItemState>(this)?.radio))
}
fn menu_set_radio(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<MenuItemState>(this)?.radio = tjs2::ops::truthy(&val);
    Ok(())
}

fn menu_get_shortcut(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::string(vm.native_state::<MenuItemState>(this)?.shortcut.clone()))
}
fn menu_set_shortcut(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<MenuItemState>(this)?.shortcut = tjs2::ops::to_string(&val);
    Ok(())
}

fn menu_get_visible(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::bool(vm.native_state::<MenuItemState>(this)?.visible))
}
fn menu_set_visible(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    vm.native_state_mut::<MenuItemState>(this)?.visible = tjs2::ops::truthy(&val);
    Ok(())
}

fn menu_get_root(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let mut cur = this;
    for _ in 0..64 {
        let st = vm.native_state::<MenuItemState>(cur)?;
        if st.root || st.parent.is_none() {
            return Ok(Value::Object(cur));
        }
        match st.parent {
            Some(p) => cur = p,
            None => return Ok(Value::Object(cur)),
        }
    }
    Ok(Value::Object(cur))
}

fn menu_get_window(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let mut cur = this;
    for _ in 0..64 {
        let st = vm.native_state::<MenuItemState>(cur)?;
        if let Some(w) = st.window {
            return Ok(Value::Object(w));
        }
        match st.parent {
            Some(p) => cur = p,
            None => return Ok(Value::Void),
        }
    }
    Ok(Value::Void)
}

fn menu_get_index(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let parent = vm.native_state::<MenuItemState>(this)?.parent;
    if let Some(pid) = parent {
        if let Ok(pst) = vm.native_state::<MenuItemState>(pid) {
            if let Some(pos) = pst.children.iter().position(|x| *x == this) {
                return Ok(Value::Integer(pos as i64));
            }
        }
    }
    Ok(Value::Integer(0))
}
fn menu_set_index(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let idx = tjs2::ops::to_integer(&val);
    let parent = vm.native_state::<MenuItemState>(this)?.parent;
    if let Some(pid) = parent {
        let mut pst = vm.native_state_mut::<MenuItemState>(pid)?;
        if let Some(pos) = pst.children.iter().position(|x| *x == this) {
            pst.children.remove(pos);
            let len = pst.children.len() as i64;
            pst.children.insert(idx.clamp(0, len) as usize, this);
        }
    }
    Ok(())
}

fn menu_get_dummy_zero(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0))
}

fn menu_add(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let item = args[0]
        .as_object()
        .ok_or_else(|| TjsThrow::error("please specify a MenuItem"))?;
    if vm.native_state::<MenuItemState>(item).is_err() {
        return Err(TjsThrow::error("please specify a MenuItem"));
    }
    // detach from old parent
    let old_parent = vm.native_state::<MenuItemState>(item)?.parent;
    if let Some(op) = old_parent {
        if let Ok(mut pst) = vm.native_state_mut::<MenuItemState>(op) {
            pst.children.retain(|x| *x != item);
        }
    }
    let win = {
        let st = vm.native_state::<MenuItemState>(this)?;
        st.window
    };
    {
        let mut pst = vm.native_state_mut::<MenuItemState>(this)?;
        pst.children.push(item);
    }
    if let Ok(mut ist) = vm.native_state_mut::<MenuItemState>(item) {
        ist.parent = Some(this);
        if ist.window.is_none() {
            ist.window = win;
        }
    }
    Ok(Value::Void)
}

fn menu_insert(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let item = args[0]
        .as_object()
        .ok_or_else(|| TjsThrow::error("please specify a MenuItem"))?;
    let index = arg_i64(args, 1);
    if vm.native_state::<MenuItemState>(item).is_err() {
        return Err(TjsThrow::error("please specify a MenuItem"));
    }
    let old_parent = vm.native_state::<MenuItemState>(item)?.parent;
    if let Some(op) = old_parent {
        if let Ok(mut pst) = vm.native_state_mut::<MenuItemState>(op) {
            pst.children.retain(|x| *x != item);
        }
    }
    let win = vm.native_state::<MenuItemState>(this)?.window;
    {
        let mut pst = vm.native_state_mut::<MenuItemState>(this)?;
        let len = pst.children.len() as i64;
        let idx = index.clamp(0, len) as usize;
        pst.children.insert(idx, item);
    }
    if let Ok(mut ist) = vm.native_state_mut::<MenuItemState>(item) {
        ist.parent = Some(this);
        if ist.window.is_none() {
            ist.window = win;
        }
    }
    Ok(Value::Void)
}

fn menu_remove(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("too few arguments"));
    }
    let item = args[0]
        .as_object()
        .ok_or_else(|| TjsThrow::error("please specify a MenuItem"))?;
    let found = {
        let mut pst = vm.native_state_mut::<MenuItemState>(this)?;
        let before = pst.children.len();
        pst.children.retain(|x| *x != item);
        pst.children.len() != before
    };
    if !found {
        return Err(TjsThrow::error("not a child MenuItem"));
    }
    if let Ok(mut ist) = vm.native_state_mut::<MenuItemState>(item) {
        if ist.parent == Some(this) {
            ist.parent = None;
        }
    }
    Ok(Value::Void)
}

fn collect_host_items(
    vm: &mut Vm,
    parent: ObjId,
    next_id: &mut i64,
    id_map: &mut std::collections::HashMap<i64, ObjId>,
) -> Vec<crate::main::host_ui::HostMenuItem> {
    let children = vm
        .native_state::<MenuItemState>(parent)
        .map(|s| s.children.clone())
        .unwrap_or_default();
    let mut out = Vec::new();
    for child in children {
        let st = match vm.native_state::<MenuItemState>(child) {
            Ok(st) => st.clone(),
            Err(_) => continue,
        };
        if !st.visible {
            continue;
        }
        // "-" is KAG3's separator convention; "" / "+" are placeholders the
        // reference hosts skip.
        if st.caption == "-" {
            out.push(crate::main::host_ui::HostMenuItem {
                id: 0,
                caption: st.caption.clone(),
                checked: false,
                enabled: false,
                separator: true,
                children: Vec::new(),
            });
            continue;
        }
        if st.caption.is_empty() || st.caption == "+" {
            continue;
        }
        if !st.children.is_empty() {
            let children_items = collect_host_items(vm, child, next_id, id_map);
            if children_items.is_empty() {
                continue;
            }
            out.push(crate::main::host_ui::HostMenuItem {
                id: 0,
                caption: st.caption,
                checked: st.checked,
                enabled: st.enabled,
                separator: false,
                children: children_items,
            });
        } else {
            let id = *next_id;
            *next_id += 1;
            id_map.insert(id, child);
            out.push(crate::main::host_ui::HostMenuItem {
                id,
                caption: st.caption,
                checked: st.checked,
                enabled: st.enabled,
                separator: false,
                children: Vec::new(),
            });
        }
    }
    out
}

/// Fire a menu item's click handler the same way `fireClick()` does: TJS
/// subclasses (KAGMenuItem) run their own `onClick`, otherwise the native
/// `onClick` (window action) handles it.
fn click_menu_item(vm: &mut Vm, item: ObjId) -> Result<(), TjsThrow> {
    let _ = vm.call_method(Value::Object(item), "onClick", Vec::new())?;
    Ok(())
}

/// Show `root`'s menu tree through the host UI and fire the clicked item.
/// Returns `true` when the menu was actually shown.
fn popup_menu_tree(vm: &mut Vm, root: ObjId, x: i64, y: i64) -> Result<bool, TjsThrow> {
    let Some((ui, ctx)) = crate::main::host_ui::active_host_ui(vm) else {
        return Ok(false);
    };
    let mut next_id = 1i64;
    let mut id_map = std::collections::HashMap::new();
    let items = collect_host_items(vm, root, &mut next_id, &mut id_map);
    if items.is_empty() {
        return Ok(false);
    }
    // The host UI blocks until the popup closes, so script runs only after
    // the native menu loop has ended.
    let chosen = ui.popup_menu(&ctx, x, y, &items);
    if let Some(id) = chosen {
        if let Some(&item) = id_map.get(&id) {
            click_menu_item(vm, item)?;
        }
    }
    Ok(true)
}

fn menu_popup(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 3 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let _flags = arg_i64(args, 0);
    let x = arg_i64(args, 1);
    let y = arg_i64(args, 2);
    let _ = vm.native_state::<MenuItemState>(this)?;
    let shown = popup_menu_tree(vm, this, x, y)?;
    Ok(Value::Integer(if shown { 1 } else { 0 }))
}

/// Host-triggered in-game menu (F1 on desktop, three-finger tap on touch
/// devices): pop up the active window's root `Window.menu` tree.
pub fn invoke_active_window_menu(vm: &mut Vm, x: i64, y: i64) -> Result<bool, TjsThrow> {
    use crate::classes::window::WindowState;
    let Some(win) = crate::classes::layer_core::active_window_id(vm) else {
        return Ok(false);
    };
    let root = match vm.native_state::<WindowState>(win).map(|st| st.menu) {
        Ok(Some(m)) => m,
        Ok(None) => {
            // Lazily create the root menu like the `Window.menu` getter does.
            let m = new_menu_item(vm, win, true)?;
            vm.native_state_mut::<WindowState>(win)?.menu = Some(m);
            m
        }
        Err(_) => return Ok(false),
    };
    popup_menu_tree(vm, root, x, y)
}

fn menu_on_click(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let win = vm
        .native_state::<MenuItemState>(this)
        .ok()
        .and_then(|s| s.window);
    if let Some(w) = win {
        if vm.arena.get(w).is_some() {
            invoke_action(vm, w, "onClick", this, &[])?;
        }
    }
    Ok(Value::Void)
}

fn menu_fire_click(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    // fireClick invokes the item's own onClick method (script overrides
    // receive it, and KAGMenuItem.click() runs its command).
    let _ = vm.call_method(Value::Object(this), "onClick", Vec::new())?;
    Ok(Value::Void)
}

fn menu_get_text_to_keycode(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let d = tjs2::new_dictionary(vm);
    if let Value::Object(id) = d {
        vm.put_prop(id, "bksp", Value::Integer(8));
        vm.put_prop(id, "pgup", Value::Integer(33));
        vm.put_prop(id, "pgdn", Value::Integer(34));
    }
    Ok(d)
}

fn menu_get_keycode_to_text(vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
    let mut items = Vec::new();
    // Dense array indexed by keycode: build a dictionary-like array via
    // explicit props (only the compatibility entries are populated).
    let arr = tjs2::new_array(vm, std::mem::take(&mut items));
    if let Value::Object(id) = arr {
        let mut set = |k: i64, s: &str| {
            vm.put_prop(id, &k.to_string(), Value::string(s));
        };
        set(8, "BkSp");
        set(33, "PgUp");
        set(34, "PgDn");
    }
    Ok(arr)
}

native_class! {
    class MenuItemImpl: MENU_ITEM_CLASS {
        name: "MenuItem";
        state: MenuItemState;
        construct: menu_construct;
        members: {
            (method "finalize" => menu_noop),
            (method "add" => menu_add),
            (method "insert" => menu_insert),
            (method "remove" => menu_remove),
            (method "popup" => menu_popup),
            (method "onClick" => menu_on_click),
            (method "fireClick" => menu_fire_click),
            (getter "HMENU" => menu_get_dummy_zero),
            (static getter "textToKeycode" => menu_get_text_to_keycode),
            (static getter "keycodeToText" => menu_get_keycode_to_text),
            (getter "caption" => menu_get_caption),
            (setter "caption" => menu_set_caption),
            (getter "checked" => menu_get_checked),
            (setter "checked" => menu_set_checked),
            (getter "enabled" => menu_get_enabled),
            (setter "enabled" => menu_set_enabled),
            (getter "group" => menu_get_group),
            (setter "group" => menu_set_group),
            (getter "radio" => menu_get_radio),
            (setter "radio" => menu_set_radio),
            (getter "shortcut" => menu_get_shortcut),
            (setter "shortcut" => menu_set_shortcut),
            (getter "visible" => menu_get_visible),
            (setter "visible" => menu_set_visible),
            (getter "parent" => menu_get_parent),
            (getter "children" => menu_get_children),
            (getter "root" => menu_get_root),
            (getter "window" => menu_get_window),
            (getter "index" => menu_get_index),
            (setter "index" => menu_set_index),
        }
    }
}
