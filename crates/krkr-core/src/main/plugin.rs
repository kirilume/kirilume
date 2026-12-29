//! Rust-native Kirikiri plugin system.
//!
//! Mirrors the original `TVPPlugin.cpp` / `ncbind` module model without loading
//! any native libraries:
//!
//! * an internal plugin is addressed by its module name (the storage basename,
//!   lower-cased, e.g. `extrans.dll`), and is described by a static
//!   [`PluginDef`] registered with [`register_plugin`];
//! * `Plugins.link` runs the plugin's registration callback; every capability
//!   it adds (transition handler providers, native classes, global objects) is
//!   tracked so that a failed link rolls back and `Plugins.unlink` undoes them
//!   in reverse order;
//! * registering a capability whose name is already taken throws, matching
//!   `TVPAddTransHandlerProvider`'s `Transition %1 already registerd` check.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use tjs2::{ClassMemberAttach, NativeClassDef, NativeMemberDef, ObjectData, TjsThrow, Value, Vm};

use crate::main::host::{host_handle, HostHandle};
use crate::filesystem::storage::StorageManager;

// ---------------------------------------------------------------------------
// Option access (tTVPSimpleOptionProvider semantics)
// ---------------------------------------------------------------------------

pub fn option_value(vm: &mut Vm, options: &Value, name: &str) -> Value {
    if let Value::Object(id) = options {
        vm.get_prop_value(&Value::Object(*id), name)
            .unwrap_or(Value::Void)
    } else {
        Value::Void
    }
}

pub fn option_number(vm: &mut Vm, options: &Value, name: &str) -> Option<i64> {
    let v = option_value(vm, options, name);
    if v.is_void() {
        None
    } else {
        Some(tjs2::ops::to_integer(&v))
    }
}

pub fn option_real(vm: &mut Vm, options: &Value, name: &str) -> Option<f64> {
    let v = option_value(vm, options, name);
    if v.is_void() {
        None
    } else {
        Some(tjs2::ops::to_real(&v))
    }
}

pub fn option_string(vm: &mut Vm, options: &Value, name: &str) -> Option<String> {
    let v = option_value(vm, options, name);
    if v.is_void() {
        None
    } else {
        Some(tjs2::ops::to_string(&v))
    }
}

// ---------------------------------------------------------------------------
// Transition handler provider interface
// ---------------------------------------------------------------------------

/// Per-frame state handed to a transition handler.
///
/// `src1` is the destination layer's current image and `src2` the transition
/// source layer's image (matching `tTVPDivisibleData::Src1` / `Src2` in the
/// original engine). `width`/`height` describe the destination buffer
/// (`out`), which has `width * height * 4` RGBA bytes.
pub struct TransitionFrame<'a> {
    pub elapsed_ms: i64,
    pub time_ms: i64,
    pub phase: i64,
    pub phase_max: i64,
    pub layer_type: i64,
    pub width: usize,
    pub height: usize,
    pub src1: &'a [u8],
    pub src1_w: usize,
    pub src1_h: usize,
    pub src2: &'a [u8],
    pub src2_w: usize,
    pub src2_h: usize,
    pub out: &'a mut [u8],
}

impl TransitionFrame<'_> {
    #[inline]
    pub fn px1(&self, x: i64, y: i64) -> [u8; 4] {
        crate::render::get_px(self.src1, self.src1_w, self.src1_h, x, y)
    }

    #[inline]
    pub fn px2(&self, x: i64, y: i64) -> [u8; 4] {
        crate::render::get_px(self.src2, self.src2_w, self.src2_h, x, y)
    }
}

/// Pixel sampling helper for plugin transition handlers (matches the runtime's
/// RGBA buffer layout, out-of-range reads return transparent black).
#[inline]
pub fn sample_px(buf: &[u8], w: usize, h: usize, x: i64, y: i64) -> [u8; 4] {
    crate::render::get_px(buf, w, h, x, y)
}

/// One running transition instance (original `iTVPBaseTransHandler`).
pub trait TransitionHandler: Send {
    fn process(&mut self, frame: &mut TransitionFrame<'_>);
}

/// Shared handle stored in `LayerTransition` so cloned layer snapshots keep
/// referring to the same handler (original handlers are ref-counted).
#[derive(Clone)]
pub struct TransitionHandlerSlot(Arc<Mutex<Box<dyn TransitionHandler>>>);

impl TransitionHandlerSlot {
    pub fn new(handler: Box<dyn TransitionHandler>) -> Self {
        TransitionHandlerSlot(Arc::new(Mutex::new(handler)))
    }

    pub fn process(&self, frame: &mut TransitionFrame<'_>) {
        let mut guard = match self.0.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.process(frame);
    }
}

pub struct TransitionRequest<'a> {
    pub options: &'a Value,
    pub layer_type: i64,
    pub width: i64,
    pub height: i64,
    pub src_width: i64,
    pub src_height: i64,
}

pub struct TransitionSetup {
    pub handler: Box<dyn TransitionHandler>,
    pub phase_max: i64,
    pub time_ms: i64,
    /// `ttExchange`: swap source/destination layers at completion.
    pub exchange: bool,
}

/// Transition handler provider (original `iTVPTransHandlerProvider`).
pub trait TransitionProvider: Send + Sync {
    fn name(&self) -> &'static str;
    fn start_transition(
        &self,
        vm: &mut Vm,
        request: &TransitionRequest<'_>,
    ) -> Result<TransitionSetup, TjsThrow>;
}

// ---------------------------------------------------------------------------
// Storage media (virtual `media://domain/path` providers, e.g. varfile)
// ---------------------------------------------------------------------------

/// A virtual storage media registered by a plugin (`TVPRegisterStorageMedia`).
/// Methods receive the engine VM because media may resolve paths through
/// script objects (the `var` media reads TJS globals).
pub trait StorageMedia: Send + Sync {
    /// Media name without `://` (lower case, e.g. `"var"`).
    fn name(&self) -> &'static str;
    /// `domain/path` part of the normalized storage name.
    fn exists(&self, vm: &mut Vm, path: &str) -> bool;
    fn read(&self, vm: &mut Vm, path: &str) -> Option<Vec<u8>>;
    fn write(&self, vm: &mut Vm, path: &str, data: &[u8]) -> Result<(), TjsThrow>;
}

/// Split `media://domain/path` into (lower-case media, `domain/path`,
/// normalized full name). Returns `None` when the name has no media prefix.
fn parse_media_name(name: &str) -> Option<(String, String, String)> {
    let s = name.replace('\\', "/");
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
        i += 1;
    }
    if i == 0 || i >= bytes.len() || bytes[i] != b':' {
        return None;
    }
    let media = s[..i].to_ascii_lowercase();
    let rest = &s[i + 1..];
    let (domain, raw_path): (String, String) = if let Some(after) = rest.strip_prefix("//") {
        if let Some(p) = after.strip_prefix('/') {
            (".".to_string(), format!("/{}", p))
        } else {
            match after.find('/') {
                Some(pos) => (
                    after[..pos].to_string(),
                    after[pos..].to_string(),
                ),
                None => (after.to_string(), String::new()),
            }
        }
    } else if rest.starts_with('/') {
        (".".to_string(), rest.to_string())
    } else {
        (".".to_string(), format!("/{}", rest))
    };
    if domain.is_empty() {
        return None;
    }
    let path = normalize_media_path(&raw_path);
    let full = format!("{}://{}{}", media, domain, path);
    Some((media, format!("{}{}", domain, path), full))
}

fn normalize_media_path(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    format!("/{}", parts.join("/"))
}

fn find_storage_media(vm: &Vm, media: &str) -> Option<Arc<dyn StorageMedia>> {
    let h = host_handle(vm)?;
    let found = {
        let hb = h.borrow();
        hb.storage_media
            .iter()
            .find(|m| m.name().eq_ignore_ascii_case(media))
            .cloned()
    };
    found
}

pub fn storage_exists_vm(vm: &mut Vm, name: &str) -> bool {
    if let Some((media, path, _)) = parse_media_name(name) {
        if let Some(m) = find_storage_media(vm, &media) {
            return m.exists(vm, &path);
        }
    }
    host_handle(vm)
        .map(|h| {
            let r = h.borrow().storage.exists(name);
            r
        })
        .unwrap_or(false)
}

pub fn storage_read_vm(vm: &mut Vm, name: &str) -> Option<Vec<u8>> {
    if let Some((media, path, _)) = parse_media_name(name) {
        if let Some(m) = find_storage_media(vm, &media) {
            return m.read(vm, &path);
        }
    }
    host_handle(vm).and_then(|h| {
        let r = h.borrow().storage.read(name);
        r
    })
}

pub fn storage_read_bin_vm(vm: &mut Vm, name: &str, mode: &str) -> Option<Vec<u8>> {
    if let Some((media, path, _)) = parse_media_name(name) {
        if let Some(m) = find_storage_media(vm, &media) {
            return m.read(vm, &path);
        }
    }
    host_handle(vm).and_then(|h| {
        let r = if mode.is_empty() {
            h.borrow().storage.read(name)
        } else {
            h.borrow().storage.read_bin_mode(name, mode)
        };
        r
    })
}

pub fn storage_read_text_vm(vm: &mut Vm, name: &str, mode: &str) -> Option<String> {
    if let Some((media, path, _)) = parse_media_name(name) {
        if let Some(m) = find_storage_media(vm, &media) {
            let bytes = m.read(vm, &path)?;
            return Some(
                host_handle(vm)
                    .map(|h| {
                        let t = h.borrow().storage.decode_text_bytes(&bytes);
                        t
                    })
                    .unwrap_or_else(|| String::from_utf8_lossy(&bytes).into_owned()),
            );
        }
    }
    host_handle(vm).and_then(|h| {
        let r = if mode.is_empty() {
            h.borrow().storage.read_text(name)
        } else {
            h.borrow().storage.read_text_mode(name, mode)
        };
        r
    })
}

pub fn storage_placed_path_vm(vm: &mut Vm, name: &str) -> String {
    if let Some((media, path, full)) = parse_media_name(name) {
        if let Some(m) = find_storage_media(vm, &media) {
            return if m.exists(vm, &path) {
                full
            } else {
                String::new()
            };
        }
    }
    host_handle(vm)
        .map(|h| {
            let r = h.borrow().storage.get_placed_path(name);
            r
        })
        .unwrap_or_default()
}

pub fn storage_write_vm(vm: &mut Vm, name: &str, data: &[u8]) -> Result<(), String> {
    if let Some((media, path, _)) = parse_media_name(name) {
        if let Some(m) = find_storage_media(vm, &media) {
            return m.write(vm, &path, data).map_err(|e| e.message());
        }
    }
    let result = host_handle(vm)
        .map(|h| h.borrow().storage.write(name, data))
        .unwrap_or_else(|| Err("host not available".to_string()));
    result
}

pub fn storage_write_bin_vm(
    vm: &mut Vm,
    name: &str,
    data: &[u8],
    mode: &str,
) -> Result<(), String> {
    if let Some((media, path, _)) = parse_media_name(name) {
        if let Some(m) = find_storage_media(vm, &media) {
            return m.write(vm, &path, data).map_err(|e| e.message());
        }
    }
    let result = host_handle(vm)
        .map(|h| h.borrow().storage.write_bin_file(name, data, mode))
        .unwrap_or_else(|| Err("host not available".to_string()));
    result
}

pub fn storage_write_text_vm(
    vm: &mut Vm,
    name: &str,
    text: &str,
    mode: &str,
) -> Result<(), String> {
    if let Some((media, path, _)) = parse_media_name(name) {
        if let Some(m) = find_storage_media(vm, &media) {
            let bytes = crate::filesystem::storage::encode_text_stream(text, mode)?;
            return m.write(vm, &path, &bytes).map_err(|e| e.message());
        }
    }
    let result = host_handle(vm)
        .map(|h| h.borrow().storage.write_text_file(name, text, mode))
        .unwrap_or_else(|| Err("host not available".to_string()));
    result
}

// ---------------------------------------------------------------------------
// Plugin definitions and registration context
// ---------------------------------------------------------------------------

pub type PluginRegisterFn = fn(&mut PluginContext<'_>) -> Result<(), TjsThrow>;
pub type PluginUnregisterFn = fn();

pub struct PluginDef {
    /// Module name registered in the internal plugin table (`NCB_MODULE_NAME`).
    pub name: &'static str,
    pub register: PluginRegisterFn,
    /// Optional post-unregistration hook (`NCB_POST_UNREGIST_CALLBACK`).
    pub unregister: Option<PluginUnregisterFn>,
}

fn registry() -> &'static Mutex<Vec<&'static PluginDef>> {
    static REGISTRY: OnceLock<Mutex<Vec<&'static PluginDef>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(Vec::new()))
}

/// Register an internal plugin definition. Idempotent for the same static.
pub fn register_plugin(def: &'static PluginDef) {
    let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    if reg.iter().any(|d| std::ptr::eq(*d, def)) {
        return;
    }
    reg.push(def);
}

/// `TVPExtractStorageName` + `ncbind` lower-casing.
pub fn normalize_plugin_name(name: &str) -> String {
    StorageManager::extract_storage_name(name).to_lowercase()
}

fn definitions_for(module: &str) -> Vec<&'static PluginDef> {
    let reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    reg.iter()
        .copied()
        .filter(|d| normalize_plugin_name(d.name) == module)
        .collect()
}

fn restore_global_class(vm: &mut Vm, global: &str, saved: Option<Value>, class_key: &str) {
    match saved {
        Some(v) => vm.put_global(global, v.clone()),
        None => {
            vm.remove_global(global);
        }
    }
    vm.unregister_native_class(class_key);
}

#[derive(Clone)]
pub enum PluginResource {
    TransitionProvider(String),
    NativeClass(&'static str),
    Global(String),
    NativeClassMembers {
        class_name: &'static str,
        saved: Vec<ClassMemberAttach>,
    },
    NestedNativeClass {
        parent_class: &'static str,
        member: &'static str,
        class_name: &'static str,
    },
    GlobalClassOverride {
        global: String,
        saved: Option<Value>,
        class_key: &'static str,
    },
    StorageMedia(String),
    ArchiveFormat(String),
    ImageDecoder(String),
    AudioDecoder(String),
    Xp3FilterHook,
}

/// Registration handle passed to a plugin's `register` callback.
pub struct PluginContext<'a> {
    vm: &'a mut Vm,
    host: HostHandle,
    resources: Vec<PluginResource>,
}

impl<'a> PluginContext<'a> {
    fn new(vm: &'a mut Vm, host: HostHandle) -> Self {
        PluginContext {
            vm,
            host,
            resources: Vec::new(),
        }
    }

    pub fn vm(&mut self) -> &mut Vm {
        self.vm
    }

    pub fn register_transition_provider(
        &mut self,
        provider: Arc<dyn TransitionProvider>,
    ) -> Result<(), TjsThrow> {
        let name = provider.name().to_string();
        let exists = self
            .host
            .borrow()
            .transition_providers
            .contains_key(&name);
        if exists {
            return Err(TjsThrow::error(format!(
                "Transition {} already registerd",
                name
            )));
        }
        self.host
            .borrow_mut()
            .transition_providers
            .insert(name.clone(), provider);
        self.resources
            .push(PluginResource::TransitionProvider(name));
        Ok(())
    }

    pub fn register_native_class(
        &mut self,
        def: &'static NativeClassDef,
    ) -> Result<(), TjsThrow> {
        if self.vm.native_classes.contains_key(def.name) {
            return Err(TjsThrow::error(format!(
                "Class {} already registered",
                def.name
            )));
        }
        self.vm.register_native_class(def)?;
        self.resources.push(PluginResource::NativeClass(def.name));
        Ok(())
    }

    pub fn register_global(&mut self, name: &str, value: Value) -> Result<(), TjsThrow> {
        // ncbind's PostRegistCallback registers globals with TJS_MEMBERENSURE,
        // replacing any existing global of the same name (game patches often
        // install script stubs such as `function getDirList(){}` before the
        // real plugin module is linked).
        self.vm.put_global(name, value);
        self.resources.push(PluginResource::Global(name.to_string()));
        Ok(())
    }

    /// Create a native class object and attach it as a member of an existing
    /// native class (ncbind `NCB_SUBCLASS`). Rolled back by `Plugins.unlink`.
    pub fn register_nested_native_class(
        &mut self,
        parent_class: &'static str,
        member: &'static str,
        def: &'static NativeClassDef,
    ) -> Result<(), TjsThrow> {
        if self.vm.native_classes.contains_key(def.name) {
            return Err(TjsThrow::error(format!(
                "Class {} already registered",
                def.name
            )));
        }
        let parent_id = *self
            .vm
            .native_classes
            .get(parent_class)
            .ok_or_else(|| TjsThrow::error(format!("Class {} is not registered", parent_class)))?;
        let id = self.vm.create_native_class_object(def)?;
        self.vm.put_prop(parent_id, member, Value::Object(id));
        self.resources.push(PluginResource::NestedNativeClass {
            parent_class,
            member,
            class_name: def.name,
        });
        Ok(())
    }

    /// Replace a global class binding with an independent native class
    /// implementation (original `KAGParserEx.dll` style global class swap).
    /// The original binding is restored when the plugin is unlinked.
    pub fn replace_global_class(
        &mut self,
        global: &str,
        def: &'static NativeClassDef,
    ) -> Result<(), TjsThrow> {
        if self.vm.native_classes.contains_key(def.name) {
            return Err(TjsThrow::error(format!(
                "Class {} already registered",
                def.name
            )));
        }
        let id = self.vm.create_native_class_object(def)?;
        if let Some(o) = self.vm.arena.get_mut(id) {
            if let ObjectData::Class(cd) = &mut o.data {
                cd.name = global.to_string();
            }
            // The constructor member is registered under the native class's
            // internal name; callers invoke `<GlobalClass>.<Class>()` (e.g.
            // `global.KAGParser.KAGParser()`), so move it to the replacement
            // name as well.
            if def.name != global {
                if let Some(slot) = o.props.remove(def.name) {
                    o.props.insert(global.to_string(), slot);
                }
            }
        }
        let g = self.vm.globals;
        let saved = self
            .vm
            .get_prop_value(&Value::Object(g), global)
            .ok()
            .filter(|v| !v.is_void());
        self.vm.put_global(global, Value::Object(id));
        self.resources.push(PluginResource::GlobalClassOverride {
            global: global.to_string(),
            saved,
            class_key: def.name,
        });
        Ok(())
    }

    /// Attach native members to an existing core native class (original
    /// `NCB_ATTACH_CLASS_WITH_HOOK`). Rolled back by `Plugins.unlink`.
    pub fn attach_native_members(
        &mut self,
        class_name: &'static str,
        members: &'static [NativeMemberDef],
    ) -> Result<(), TjsThrow> {
        let saved = self.vm.attach_native_class_members(class_name, members)?;
        self.resources.push(PluginResource::NativeClassMembers { class_name, saved });
        Ok(())
    }

    /// Register a virtual storage media (original `TVPRegisterStorageMedia`).
    pub fn register_storage_media(&mut self, media: Arc<dyn StorageMedia>) -> Result<(), TjsThrow> {
        let name = media.name().to_ascii_lowercase();
        let exists = self
            .host
            .borrow()
            .storage_media
            .iter()
            .any(|m| m.name().eq_ignore_ascii_case(&name));
        if exists {
            return Err(TjsThrow::error(format!(
                "Media name {} has already been registered",
                name
            )));
        }
        self.host.borrow_mut().storage_media.push(media);
        self.resources.push(PluginResource::StorageMedia(name));
        Ok(())
    }

    /// Register an archive format handler (`TVPRegisterArchiveFormat`).
    pub fn register_archive_format(
        &mut self,
        format: Arc<dyn crate::filesystem::archive::ArchiveFormat>,
    ) -> Result<(), TjsThrow> {
        let name = format.name().to_string();
        let added = self
            .host
            .borrow_mut()
            .storage
            .add_archive_format(format);
        if !added {
            return Err(TjsThrow::error(format!(
                "Archive format {} already registered",
                name
            )));
        }
        self.resources.push(PluginResource::ArchiveFormat(name));
        Ok(())
    }

    /// Register an image decoder (`TVPRegisterGraphicLoadingHandler`).
    pub fn register_image_decoder(
        &mut self,
        decoder: Arc<dyn crate::media::image::ImageDecoder>,
    ) -> Result<(), TjsThrow> {
        let name = decoder.name().to_string();
        if !self.host.borrow_mut().storage.add_image_decoder(decoder) {
            return Err(TjsThrow::error(format!(
                "Graphic format {} already registered",
                name
            )));
        }
        self.resources.push(PluginResource::ImageDecoder(name));
        Ok(())
    }

    /// Register a wave decoder (`TVPRegisterWaveDecoderCreator`).
    pub fn register_audio_decoder(
        &mut self,
        decoder: Arc<dyn crate::media::audio::AudioDecoder>,
    ) -> Result<(), TjsThrow> {
        let name = decoder.name().to_string();
        if !self.host.borrow_mut().storage.add_audio_decoder(decoder) {
            return Err(TjsThrow::error(format!(
                "Wave decoder {} already registered",
                name
            )));
        }
        self.resources.push(PluginResource::AudioDecoder(name));
        Ok(())
    }

    /// Install the XP3 archive extraction/content filter hook.
    pub fn register_xp3_filter_hook(
        &mut self,
        hook: Box<dyn crate::filesystem::xp3filter::Xp3FilterHook>,
    ) -> Result<(), TjsThrow> {
        self.host
            .borrow_mut()
            .storage
            .set_xp3_filter_hook(Some(hook));
        self.resources.push(PluginResource::Xp3FilterHook);
        Ok(())
    }

    /// Access the engine host (project directory, storage, etc.).
    pub fn host(&self) -> &HostHandle {
        &self.host
    }

    fn remove_resource(&mut self, res: PluginResource) {
        match res {
            PluginResource::TransitionProvider(name) => {
                self.host.borrow_mut().transition_providers.remove(&name);
            }
            PluginResource::NativeClass(name) => {
                self.vm.unregister_native_class(name);
            }
            PluginResource::Global(name) => {
                self.vm.remove_global(&name);
            }
            PluginResource::NativeClassMembers { class_name, saved } => {
                let _ = class_name;
                for att in saved.iter().rev() {
                    self.vm.detach_native_class_member(att);
                }
            }
            PluginResource::NestedNativeClass {
                parent_class,
                member,
                class_name,
            } => {
                if let Some(parent_id) = self.vm.native_classes.get(parent_class).copied() {
                    if let Some(o) = self.vm.arena.get_mut(parent_id) {
                        o.props.remove(member);
                    }
                }
                self.vm.unregister_native_class(class_name);
            }
            PluginResource::GlobalClassOverride {
                global,
                saved,
                class_key,
            } => {
                restore_global_class(self.vm, &global, saved, class_key);
            }
            PluginResource::StorageMedia(name) => {
                self.host
                    .borrow_mut()
                    .storage_media
                    .retain(|m| !m.name().eq_ignore_ascii_case(&name));
            }
            PluginResource::ArchiveFormat(name) => {
                self.host.borrow_mut().storage.remove_archive_format(&name);
            }
            PluginResource::ImageDecoder(name) => {
                self.host.borrow_mut().storage.remove_image_decoder(&name);
            }
            PluginResource::AudioDecoder(name) => {
                self.host.borrow_mut().storage.remove_audio_decoder(&name);
            }
            PluginResource::Xp3FilterHook => {
                self.host.borrow_mut().storage.set_xp3_filter_hook(None);
            }
        }
    }

    fn rollback(&mut self) {
        while let Some(res) = self.resources.pop() {
            self.remove_resource(res);
        }
    }
}

/// Capacities owned by a loaded plugin, kept for `Plugins.unlink`.
pub struct LoadedPlugin {
    resources: Vec<PluginResource>,
    unregister: Vec<PluginUnregisterFn>,
}

// ---------------------------------------------------------------------------
// Plugin manager entry points (Plugins class / app startup)
// ---------------------------------------------------------------------------

/// Internal modules linked by the engine at startup, in the same order as the
/// original `TVPLoadInternalPlugins()` (`plugins/TVPPlugin.cpp`). Only modules
/// actually registered in the Rust plugin registry are linked.
pub const INTERNAL_PLUGINS: &[&str] = &[
    "kirikiroid2.dll",
    "xp3filter.dll",
    "win32dialog.dll",
    "varfile.dll",
    "shrinkCopy.dll",
];

/// Link every registered internal plugin (original `TVPLoadInternalPlugins`).
pub fn load_internal_plugins(vm: &mut Vm) -> Result<(), TjsThrow> {
    for name in INTERNAL_PLUGINS {
        link_plugin(vm, name)?;
    }
    Ok(())
}

/// Load an internal plugin by name. Unknown plugins are ignored, matching
/// `TVPLoadPlugin`'s unconditional `ncbAutoRegister::LoadModule` call. A
/// plugin registration error (e.g. provider/class conflict) propagates to the
/// caller after rolling back partial registrations.
pub fn link_plugin(vm: &mut Vm, raw_name: &str) -> Result<bool, TjsThrow> {
    let module = normalize_plugin_name(raw_name);
    let Some(host) = host_handle(vm) else {
        return Ok(false);
    };
    if host.borrow().loaded_plugins.contains_key(&module) {
        return Ok(false);
    }
    let defs = definitions_for(&module);
    if defs.is_empty() {
        return Ok(false);
    }
    let mut ctx = PluginContext::new(vm, host.clone());
    for def in &defs {
        if let Err(err) = (def.register)(&mut ctx) {
            ctx.rollback();
            return Err(err);
        }
    }
    let resources = ctx.resources.clone();
    let unregister: Vec<PluginUnregisterFn> = defs
        .iter()
        .rev()
        .filter_map(|d| d.unregister)
        .collect();
    drop(ctx);
    host.borrow_mut()
        .loaded_plugins
        .insert(module, LoadedPlugin { resources, unregister });
    Ok(true)
}

/// Unload a loaded plugin, removing its registrations in reverse order.
/// Returns `false` when the plugin was not loaded.
pub fn unload_plugin(vm: &mut Vm, raw_name: &str) -> bool {
    let module = normalize_plugin_name(raw_name);
    let Some(host) = host_handle(vm) else {
        return false;
    };
    let loaded = host.borrow_mut().loaded_plugins.remove(&module);
    let Some(loaded) = loaded else {
        return false;
    };
    for res in loaded.resources.into_iter().rev() {
        match res {
            PluginResource::TransitionProvider(name) => {
                host.borrow_mut().transition_providers.remove(&name);
            }
            PluginResource::NativeClass(name) => {
                vm.unregister_native_class(name);
            }
            PluginResource::Global(name) => {
                vm.remove_global(&name);
            }
            PluginResource::NativeClassMembers { class_name, saved } => {
                let _ = class_name;
                for att in saved.iter().rev() {
                    vm.detach_native_class_member(att);
                }
            }
            PluginResource::NestedNativeClass {
                parent_class,
                member,
                class_name,
            } => {
                if let Some(parent_id) = vm.native_classes.get(parent_class).copied() {
                    if let Some(o) = vm.arena.get_mut(parent_id) {
                        o.props.remove(member);
                    }
                }
                vm.unregister_native_class(class_name);
            }
            PluginResource::GlobalClassOverride {
                global,
                saved,
                class_key,
            } => {
                restore_global_class(vm, &global, saved, class_key);
            }
            PluginResource::StorageMedia(name) => {
                host.borrow_mut()
                    .storage_media
                    .retain(|m| !m.name().eq_ignore_ascii_case(&name));
            }
            PluginResource::ArchiveFormat(name) => {
                host.borrow_mut().storage.remove_archive_format(&name);
            }
            PluginResource::ImageDecoder(name) => {
                host.borrow_mut().storage.remove_image_decoder(&name);
            }
            PluginResource::AudioDecoder(name) => {
                host.borrow_mut().storage.remove_audio_decoder(&name);
            }
            PluginResource::Xp3FilterHook => {
                host.borrow_mut().storage.set_xp3_filter_hook(None);
            }
        }
    }
    for hook in loaded.unregister {
        hook();
    }
    host.borrow_mut().need_render = true;
    true
}

/// Loaded plugin module names, sorted (original `TVPRegisteredPlugins` set).
pub fn loaded_plugin_names(vm: &Vm) -> Vec<String> {
    host_handle(vm)
        .map(|h| h.borrow().loaded_plugins.keys().cloned().collect())
        .unwrap_or_default()
}

/// Whether an internal plugin with this module name is available to link.
pub fn is_plugin_available(raw_name: &str) -> bool {
    !definitions_for(&normalize_plugin_name(raw_name)).is_empty()
}

/// Resolve a transition provider by name. Missing names fall back to
/// `crossfade` like `TVPFindTransHandlerProvider` (with a one-time warning).
pub fn find_transition_provider(
    vm: &Vm,
    name: &str,
) -> Option<Arc<dyn TransitionProvider>> {
    let host = host_handle(vm)?;
    let hb = host.borrow();
    if let Some(p) = hb.transition_providers.get(name) {
        return Some(p.clone());
    }
    let fallback = hb.transition_providers.get("crossfade").cloned();
    drop(hb);
    static SHOWED: AtomicBool = AtomicBool::new(false);
    if !SHOWED.swap(true, Ordering::Relaxed) {
        eprintln!("Cannot find transition handler {}", name);
    }
    fallback
}

/// Sorted list of registered transition provider names (diagnostics/tests).
pub fn transition_provider_names(vm: &Vm) -> Vec<String> {
    let Some(host) = host_handle(vm) else {
        return Vec::new();
    };
    let mut names: Vec<String> = host
        .borrow()
        .transition_providers
        .keys()
        .cloned()
        .collect();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::main::host::{Host, HostHandle};
    use std::sync::atomic::AtomicUsize;
    use tjs2::native_class;

    fn test_vm() -> Vm {
        let storage = StorageManager::open(&std::env::temp_dir()).expect("temp storage");
        let host = Host::new(storage, String::new(), true);
        let handle = HostHandle::new(host);
        let empty = tjs2::compile("").expect("compile");
        let mut vm = Vm::new(empty);
        vm.set_host(handle);
        vm
    }

    struct DummyHandler;
    impl TransitionHandler for DummyHandler {
        fn process(&mut self, _frame: &mut TransitionFrame<'_>) {}
    }

    struct MockProvider(&'static str);
    impl TransitionProvider for MockProvider {
        fn name(&self) -> &'static str {
            self.0
        }
        fn start_transition(
            &self,
            _vm: &mut Vm,
            _req: &TransitionRequest<'_>,
        ) -> Result<TransitionSetup, TjsThrow> {
            Ok(TransitionSetup {
                handler: Box::new(DummyHandler),
                phase_max: 255,
                time_ms: 10,
                exchange: true,
            })
        }
    }

    fn test_class_ping(
        _vm: &mut Vm,
        _this: tjs2::ObjId,
        _args: &[Value],
    ) -> Result<Value, TjsThrow> {
        Ok(Value::Integer(7))
    }

    native_class! {
        class PluginTestClass: PLUGIN_TEST_CLASS {
            name: "PluginTestClass";
            state: ();
            members: {
                (static method "ping" => test_class_ping),
            }
        }
    }

    static HOOK_A: AtomicUsize = AtomicUsize::new(0);
    fn unregister_a() {
        HOOK_A.fetch_add(1, Ordering::SeqCst);
    }
    fn register_a(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
        ctx.register_global("PluginAGlobal", Value::Integer(42))?;
        ctx.register_native_class(&PLUGIN_TEST_CLASS)?;
        ctx.register_transition_provider(Arc::new(MockProvider("plugin-a-trans")))?;
        Ok(())
    }
    static PLUGIN_A: PluginDef = PluginDef {
        name: "test-plugin-a.dll",
        register: register_a,
        unregister: Some(unregister_a),
    };

    fn register_b(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
        ctx.register_global("PluginBGlobal", Value::Integer(1))?;
        ctx.register_transition_provider(Arc::new(MockProvider("plugin-b-trans")))?;
        Ok(())
    }
    static PLUGIN_B: PluginDef = PluginDef {
        name: "test-plugin-b.dll",
        register: register_b,
        unregister: None,
    };

    fn register_c(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
        ctx.register_global("ConflictLeakGlobal", Value::Integer(9))?;
        ctx.register_transition_provider(Arc::new(MockProvider("plugin-b-trans")))?;
        Ok(())
    }
    static PLUGIN_C: PluginDef = PluginDef {
        name: "test-plugin-c.dll",
        register: register_c,
        unregister: None,
    };

    fn register_d(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
        ctx.register_global("CoreLeakGlobal", Value::Integer(5))?;
        ctx.register_transition_provider(Arc::new(MockProvider("crossfade")))?;
        Ok(())
    }
    static PLUGIN_D: PluginDef = PluginDef {
        name: "test-plugin-d.dll",
        register: register_d,
        unregister: None,
    };

    #[test]
    fn normalize_plugin_name_uses_storage_basename_and_lowercase() {
        assert_eq!(normalize_plugin_name("extrans.dll"), "extrans.dll");
        assert_eq!(normalize_plugin_name("C:/foo/EXTRANS.DLL"), "extrans.dll");
        assert_eq!(normalize_plugin_name("plugin\\sub\\Wave.TPM"), "wave.tpm");
        assert_eq!(normalize_plugin_name("data.xp3>mod.dll"), "mod.dll");
    }

    #[test]
    fn core_transition_providers_are_registered() {
        let vm = test_vm();
        assert_eq!(
            transition_provider_names(&vm),
            vec![
                "crossfade".to_string(),
                "scroll".to_string(),
                "universal".to_string()
            ]
        );
        let p = find_transition_provider(&vm, "universal").expect("provider");
        assert_eq!(p.name(), "universal");
        let missing = find_transition_provider(&vm, "does-not-exist").expect("fallback");
        assert_eq!(missing.name(), "crossfade");
    }

    #[test]
    fn link_registers_resources_and_unlink_undoes_them() {
        register_plugin(&PLUGIN_A);
        let mut vm = test_vm();
        assert!(is_plugin_available("C:/plugins/TEST-PLUGIN-A.DLL"));
        assert!(!is_plugin_available("missing.dll"));

        assert!(link_plugin(&mut vm, "C:/plugins/TEST-PLUGIN-A.DLL").unwrap());
        assert_eq!(loaded_plugin_names(&vm), vec!["test-plugin-a.dll".to_string()]);
        assert!(transition_provider_names(&vm)
            .iter()
            .any(|n| n == "plugin-a-trans"));
        assert!(vm.native_classes.contains_key("PluginTestClass"));
        assert!(matches!(vm.get_global("PluginAGlobal"), Value::Integer(42)));
        assert!(!vm.get_global("PluginTestClass").is_void());

        // Linking an already-loaded module is a no-op (ncbind LoadModule).
        assert!(!link_plugin(&mut vm, "test-plugin-a.dll").unwrap());
        assert_eq!(loaded_plugin_names(&vm).len(), 1);

        assert!(unload_plugin(&mut vm, "test-plugin-a.dll"));
        assert!(loaded_plugin_names(&vm).is_empty());
        assert!(!transition_provider_names(&vm)
            .iter()
            .any(|n| n == "plugin-a-trans"));
        assert!(!vm.native_classes.contains_key("PluginTestClass"));
        assert!(vm.get_global("PluginAGlobal").is_void());
        assert!(vm.get_global("PluginTestClass").is_void());
        assert_eq!(HOOK_A.load(Ordering::SeqCst), 1);

        assert!(!unload_plugin(&mut vm, "test-plugin-a.dll"));
        assert_eq!(HOOK_A.load(Ordering::SeqCst), 1);

        // Unknown plugin module: ignored, not added to the loaded list.
        assert!(!link_plugin(&mut vm, "missing.dll").unwrap());
        assert!(loaded_plugin_names(&vm).is_empty());

        // A module can be linked again after unlink.
        assert!(link_plugin(&mut vm, "test-plugin-a.dll").unwrap());
        assert!(vm.native_classes.contains_key("PluginTestClass"));
        assert!(unload_plugin(&mut vm, "test-plugin-a.dll"));
    }

    #[test]
    fn provider_conflict_fails_and_rolls_back_partial_registrations() {
        register_plugin(&PLUGIN_B);
        register_plugin(&PLUGIN_C);
        let mut vm = test_vm();
        assert!(link_plugin(&mut vm, "test-plugin-b.dll").unwrap());

        let err = link_plugin(&mut vm, "test-plugin-c.dll").unwrap_err();
        assert_eq!(err.message(), "Transition plugin-b-trans already registerd");
        assert_eq!(loaded_plugin_names(&vm), vec!["test-plugin-b.dll".to_string()]);
        assert!(vm.get_global("ConflictLeakGlobal").is_void());
        assert!(!vm.get_global("PluginBGlobal").is_void());

        assert!(unload_plugin(&mut vm, "test-plugin-b.dll"));
        assert!(link_plugin(&mut vm, "test-plugin-c.dll").unwrap());
        assert_eq!(loaded_plugin_names(&vm), vec!["test-plugin-c.dll".to_string()]);
        let p = find_transition_provider(&vm, "plugin-b-trans").expect("provider");
        assert_eq!(p.name(), "plugin-b-trans");
        assert!(unload_plugin(&mut vm, "test-plugin-c.dll"));
        assert!(vm.get_global("PluginBGlobal").is_void());
    }

    #[test]
    fn core_provider_conflict_throws_like_tvp_add_trans_handler_provider() {
        register_plugin(&PLUGIN_D);
        let mut vm = test_vm();
        let err = link_plugin(&mut vm, "test-plugin-d.dll").unwrap_err();
        assert_eq!(err.message(), "Transition crossfade already registerd");
        assert!(loaded_plugin_names(&vm).is_empty());
        assert!(vm.get_global("CoreLeakGlobal").is_void());
        assert_eq!(
            find_transition_provider(&vm, "crossfade").unwrap().name(),
            "crossfade"
        );
    }
}
