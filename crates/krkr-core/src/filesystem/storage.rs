//! Storage resolution: loose files + XP3 archives + auto paths.
//!
//! Mirrors the parts of `core/archive` and `tjsNativeStorages.cpp` that the
//! script layer depends on: `System.exePath` based lookups, `Storages.addAutoPath`
//! (directory prefixes and `archive.xp3>` archives), existence checks, text
//! decoding (UTF-8 / UTF-16 / Shift-JIS) and the path helper functions.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use tjs2::Value;

use crate::filesystem::archive::{ArchiveBackend, ArchiveFormat, Xp3Archive};
use crate::filesystem::vfs::{file_cache_bytes_from_env, CachedVfs, NativeVfs, Vfs};
use crate::filesystem::xp3filter::{
    normalize_in_archive_name, Xp3ExtractionFilterInfo, Xp3FilterHook,
};

enum MountedArchive {
    Xp3(Xp3Archive),
    Custom(Box<dyn ArchiveBackend>),
}

impl MountedArchive {
    fn exists(&self, name: &str) -> bool {
        match self {
            MountedArchive::Xp3(a) => a.exists(name),
            MountedArchive::Custom(b) => b.find(name).is_some(),
        }
    }

}

struct ArchiveMount {
    archive_path: String,
    prefix: String,
    archive: MountedArchive,
}

#[derive(Clone, Debug)]
pub enum Location {
    Local(PathBuf),
    Archive { mount: usize, name: String },
    /// PSB resource chunk addressed through the `psb://<file>/<key>` media.
    Psb { file: String, key: String },
}

#[derive(Clone)]
pub struct Found {
    pub location: Location,
    pub placed: String,
}

enum AutoEntry {
    Dir(String),
    Archive(usize),
    ArchivePrefix { mount: usize, prefix: String },
}

/// Snapshot of the auto-path entries that can currently match a lookup: a
/// directory entry is kept only when its local directory exists or an archive
/// mount covers the prefix, and an archive-prefix entry only when its mount
/// covers the prefix. Games add hundreds of auto paths, so scanning the full
/// list on every miss is costly; the snapshot is rebuilt lazily and dropped
/// whenever the auto-path list, mounts or caches are invalidated.
enum PlannedAuto {
    Dir {
        prefix: String,
        prefix_lower: String,
        local: bool,
        mounts: Rc<Vec<usize>>,
    },
    Archive(usize),
    ArchivePrefix {
        mount: usize,
        prefix: String,
        prefix_lower: String,
    },
}

pub struct StorageManager {
    pub base_dir: PathBuf,
    pub base_dir_str: String,
    /// Reference `System.exeName`: normalized path of the project data
    /// archive (or project directory when opened as a directory).
    pub project_data_str: String,
    /// Reference `System.dataPath`: default save directory `savedata/`.
    pub save_dir_str: String,
    auto_paths: Vec<AutoEntry>,
    mounts: Vec<ArchiveMount>,
    /// Mount index of the project data archive when the game was opened from
    /// an archive file (reference `TVPProjectData` = `data.xp3>`): relative
    /// storage names resolve against its root before any auto path. `None`
    /// for directory projects (the loose project directory is the root).
    project_archive: Option<usize>,
    /// XP3 extraction/content filter hook registered by the `xp3filter`
    /// plugin (`xp3filter.tjs` isolated VM).
    xp3_filter: RefCell<Option<Box<dyn Xp3FilterHook>>>,
    /// Cached existence of local auto-path directories.
    local_dir_cache: RefCell<HashMap<String, bool>>,
    /// Bounded cache of storage names that failed `resolve`; avoids rescanning
    /// every auto path / archive on repeated optional-image probes.
    resolve_misses: RefCell<HashSet<String>>,
    /// Cached successful archive resolves (archives are immutable once
    /// mounted, so these entries never go stale; cleared on mount changes).
    resolve_hits: RefCell<HashMap<String, Found>>,
    /// Cache of directory auto-path prefixes to the mounts that contain them,
    /// avoiding a scan of every archive mount for impossible prefixes.
    dir_mount_cache: RefCell<HashMap<String, Rc<Vec<usize>>>>,
    /// Lazily built snapshot of the active auto-path entries.
    auto_plan: RefCell<Option<Rc<Vec<PlannedAuto>>>>,
    /// Per-parent-directory filter of `auto_plan` entries that can match in
    /// some archive mount (keyed by lowercased parent directory of the lookup).
    dir_plan_cache: RefCell<HashMap<String, Rc<Vec<usize>>>>,
    /// Cached loose-file directory listings (parent directory -> file names),
    /// so probing for absent loose files does not hit the filesystem each time.
    local_list_cache: RefCell<HashMap<String, Rc<Vec<String>>>>,
    /// Decoded-image memo keyed by resolved storage name (repeated layer loads
    /// of the same graphic reuse the decode), plus its total pixel bytes.
    image_cache: RefCell<HashMap<String, Rc<crate::media::image::ImageRgba>>>,
    image_cache_bytes: RefCell<usize>,
    /// Parsed PSB files addressed by the `psb://` storage media.
    psb_cache: RefCell<HashMap<String, std::rc::Rc<crate::filesystem::psbfile::PsbFileData>>>,
    /// Archive format handlers registered by plugins (ZIP/TAR/...).
    archive_formats: Vec<std::sync::Arc<dyn ArchiveFormat>>,
    /// Image decoders registered by plugins.
    image_decoders: Vec<std::sync::Arc<dyn crate::media::image::ImageDecoder>>,
    /// Audio decoders registered by plugins (MP3/Vorbis/Opus/TCWF, ...).
    audio_decoders: Vec<std::sync::Arc<dyn crate::media::audio::AudioDecoder>>,
    text_encoding: String,
    text_encoding_explicit: bool,
    /// Host filesystem backend (native `std::fs` by default).
    vfs: Arc<dyn Vfs>,
}

fn to_slash(s: &str) -> String {
    s.replace('\\', "/")
}

/// Strip `prefix` from the start of `s` ignoring case, returning the
/// remainder. Compares char by char so storage lookups do not have to allocate
/// lowercase copies of the base directory and candidate name.
fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if prefix.is_empty() {
        return Some(s);
    }
    let mut iter = s.char_indices();
    let mut end = 0usize;
    for pc in prefix.chars() {
        let (idx, sc) = iter.next()?;
        if sc != pc {
            let eq = if sc.is_ascii() && pc.is_ascii() {
                sc.eq_ignore_ascii_case(&pc)
            } else {
                sc.to_lowercase().eq(pc.to_lowercase())
            };
            if !eq {
                return None;
            }
        }
        end = idx + sc.len_utf8();
    }
    Some(&s[end..])
}

/// Pick the bootable archive of a game directory: `data.xp3` when present,
/// otherwise the non-patch `*.xp3` that contains `startup.tjs` (the main
/// archive is not always named data.xp3: main.xp3, 启动游戏.xp3, ...).
/// Falls back to the first non-patch archive when no loose `startup.tjs`
/// exists in the directory; loose-file projects return `None`.
pub fn pick_main_archive(vfs: &dyn Vfs, base_dir: &Path) -> Option<PathBuf> {
    let data_xp3 = base_dir.join("data.xp3");
    if vfs.is_file(&data_xp3) {
        return Some(data_xp3);
    }
    let mut archives: Vec<String> = vfs
        .list_dir(base_dir)
        .ok()?
        .into_iter()
        .filter(|n| {
            let lower = n.to_ascii_lowercase();
            lower.ends_with(".xp3") && !lower.contains("patch")
        })
        .collect();
    archives.sort();
    for name in &archives {
        let p = base_dir.join(name);
        if let Ok(src) = vfs.open_read(&p) {
            if let Ok(a) = Xp3Archive::open_source(src) {
                if a.exists("startup.tjs") {
                    return Some(p);
                }
            }
        }
    }
    if vfs.is_file(&base_dir.join("startup.tjs")) {
        return None;
    }
    // Win32 images with an appended XP3 archive (e.g. `xp3enc.dll`) can be
    // the game data itself: accept the first other file that boots.
    if let Ok(entries) = vfs.list_dir(base_dir) {
        let mut others: Vec<String> = entries
            .into_iter()
            .filter(|n| !n.to_ascii_lowercase().ends_with(".xp3"))
            .collect();
        others.sort();
        for name in &others {
            let p = base_dir.join(name);
            if !vfs.is_file(&p) {
                continue;
            }
            if let Ok(src) = vfs.open_read(&p) {
                if let Ok(a) = Xp3Archive::open_source(src) {
                    if a.exists("startup.tjs") {
                        return Some(p);
                    }
                }
            }
        }
    }
    archives.first().map(|n| base_dir.join(n))
}

impl StorageManager {
    pub fn open(path: &Path) -> Result<Self, String> {
        let native: Arc<dyn Vfs> = Arc::new(NativeVfs::new());
        let vfs: Arc<dyn Vfs> = Arc::new(CachedVfs::new(native, file_cache_bytes_from_env()));
        Self::open_with(path, vfs)
    }

    /// Open a project through a custom [`Vfs`] backend (tests, web/wasm).
    pub fn open_with(path: &Path, vfs: Arc<dyn Vfs>) -> Result<Self, String> {
        let (base, file_archive) = if vfs.is_file(path) {
            (
                path.parent().unwrap_or(Path::new(".")).to_path_buf(),
                Some(path.to_path_buf()),
            )
        } else {
            (path.to_path_buf(), None)
        };
        let base = vfs
            .canonicalize(&base)
            .map_err(|e| format!("cannot open data directory {}: {}", base.display(), e))?;
        let mut base_str = to_slash(&base.to_string_lossy());
        if !base_str.ends_with('/') {
            base_str.push('/');
        }
        let archive_name = file_archive
            .as_ref()
            .and_then(|f| f.file_name())
            .map(|n| to_slash(&n.to_string_lossy()));
        let project_data_str = match &archive_name {
            Some(n) => format!("{}{}", base_str, n),
            None => base_str.clone(),
        };
        let save_dir_str = format!("{}savedata/", base_str);
        let mut sm = StorageManager {
            base_dir: base,
            base_dir_str: base_str,
            project_data_str,
            save_dir_str,
            auto_paths: Vec::new(),
            mounts: Vec::new(),
            project_archive: None,
            xp3_filter: RefCell::new(None),
            local_dir_cache: RefCell::new(HashMap::new()),
            resolve_misses: RefCell::new(HashSet::new()),
            resolve_hits: RefCell::new(HashMap::new()),
            dir_mount_cache: RefCell::new(HashMap::new()),
            auto_plan: RefCell::new(None),
            dir_plan_cache: RefCell::new(HashMap::new()),
            local_list_cache: RefCell::new(HashMap::new()),
            image_cache: RefCell::new(HashMap::new()),
            image_cache_bytes: RefCell::new(0),
            psb_cache: RefCell::new(HashMap::new()),
            archive_formats: Vec::new(),
            image_decoders: Vec::new(),
            audio_decoders: Vec::new(),
            text_encoding: "Shift_JIS".to_string(),
            text_encoding_explicit: false,
            vfs,
        };
        if let Some(f) = file_archive {
            let name = f
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "data.xp3".to_string());
            let idx = sm.mount_archive_file(&name, "", &f)?;
            sm.project_archive = Some(idx);
        } else if let Some(main) = pick_main_archive(sm.vfs.as_ref(), &sm.base_dir) {
            // Auto-mount the main archive: data.xp3 when present, otherwise
            // the game's real main archive (main.xp3, 启动游戏.xp3, ...).
            if let Some(name) = main.file_name().and_then(|n| n.to_str()) {
                let name = name.to_string();
                let _ = sm.mount_archive_file(&name, "", &main);
            }
        }
        Ok(sm)
    }

    /// Install (or clear) the XP3 archive filter hook.
    pub fn set_xp3_filter_hook(&mut self, hook: Option<Box<dyn Xp3FilterHook>>) {
        *self.xp3_filter.get_mut() = hook;
    }

    /// Register a plugin archive format (`TVPRegisterArchiveFormat`).
    pub fn add_archive_format(&mut self, format: std::sync::Arc<dyn ArchiveFormat>) -> bool {
        if self
            .archive_formats
            .iter()
            .any(|f| f.name().eq_ignore_ascii_case(format.name()))
        {
            return false;
        }
        self.archive_formats.push(format);
        true
    }

    pub fn remove_archive_format(&mut self, name: &str) {
        self.archive_formats
            .retain(|f| !f.name().eq_ignore_ascii_case(name));
    }

    /// Register a plugin graphic loader (`TVPRegisterGraphicLoadingHandler`).
    pub fn add_image_decoder(
        &mut self,
        decoder: std::sync::Arc<dyn crate::media::image::ImageDecoder>,
    ) -> bool {
        if self
            .image_decoders
            .iter()
            .any(|d| d.name().eq_ignore_ascii_case(decoder.name()))
        {
            return false;
        }
        self.image_decoders.push(decoder);
        true
    }

    pub fn remove_image_decoder(&mut self, name: &str) {
        self.image_decoders
            .retain(|d| !d.name().eq_ignore_ascii_case(name));
    }

    /// Register a plugin wave decoder (`TVPRegisterWaveDecoderCreator`).
    pub fn add_audio_decoder(
        &mut self,
        decoder: std::sync::Arc<dyn crate::media::audio::AudioDecoder>,
    ) -> bool {
        if self
            .audio_decoders
            .iter()
            .any(|d| d.name().eq_ignore_ascii_case(decoder.name()))
        {
            return false;
        }
        self.audio_decoders.push(decoder);
        true
    }

    pub fn remove_audio_decoder(&mut self, name: &str) {
        self.audio_decoders
            .retain(|d| !d.name().eq_ignore_ascii_case(name));
    }

    pub fn audio_decoders(&self) -> &[std::sync::Arc<dyn crate::media::audio::AudioDecoder>] {
        &self.audio_decoders
    }

    pub fn decode_audio_i16(
        &self,
        bytes: &[u8],
        extension: &str,
    ) -> Option<Result<crate::media::audio::Pcm16Buffer, String>> {
        if let Some(r) = crate::media::audio::decode_builtin_audio(bytes, extension) {
            return Some(r);
        }
        for decoder in self.audio_decoders.iter().rev() {
            if let Some(r) = decoder.decode(bytes, extension) {
                return Some(r);
            }
        }
        None
    }

    /// Decode an image using built-in decoders, registered plugin loaders,
    /// then the generic `image` crate fallback (WebP/GIF/...).
    pub fn decode_image_bytes(
        &self,
        bytes: &[u8],
    ) -> Result<crate::media::image::ImageRgba, String> {
        if let Ok(img) = crate::media::image::decode_image(bytes) {
            return Ok(img);
        }
        for decoder in &self.image_decoders {
            if let Some(r) = decoder.decode(bytes) {
                return r;
            }
        }
        decode_image_bytes_fallback(bytes)
    }

    /// Decode an image, reusing the cached decode when the same resolved
    /// storage name was decoded before. Returns a shared handle; callers that
    /// modify pixels clone it first.
    pub fn decode_image_cached(
        &self,
        key: &str,
        bytes: &[u8],
    ) -> Result<std::rc::Rc<crate::media::image::ImageRgba>, String> {
        if let Some(img) = self.image_cache.borrow().get(key) {
            return Ok(img.clone());
        }
        let img = std::rc::Rc::new(self.decode_image_bytes(bytes)?);
        let px_bytes = img.pixels.len();
        // Cap the memo at 48 MiB of pixel data; clearing wholesale keeps the
        // bookkeeping trivial while bounding memory.
        const CAP: usize = 48 * 1024 * 1024;
        let mut cache = self.image_cache.borrow_mut();
        let mut total = *self.image_cache_bytes.borrow();
        if px_bytes <= CAP / 2 {
            if total + px_bytes > CAP {
                cache.clear();
                total = 0;
            }
            cache.insert(key.to_string(), img.clone());
            total += px_bytes;
            *self.image_cache_bytes.borrow_mut() = total;
        }
        Ok(img)
    }

    fn mount_archive_file(
        &mut self,
        name: &str,
        prefix: &str,
        path: &Path,
    ) -> Result<usize, String> {
        let archive = match self
            .vfs
            .open_read(path)
            .map_err(|e| format!("cannot open archive {}: {}", path.display(), e))
            .and_then(|source| Xp3Archive::open_source(source))
        {
            Ok(a) => MountedArchive::Xp3(a),
            Err(_) => {
                if self.archive_formats.is_empty() {
                    return Err("not an XP3 archive".to_string());
                }
                let data = self
                    .vfs
                    .read(path)
                    .map_err(|e| format!("cannot open archive {}: {}", path.display(), e))?;
                let mut opened: Option<Box<dyn ArchiveBackend>> = None;
                for fmt in &self.archive_formats {
                    if let Some(backend) = fmt.open(&data) {
                        opened = Some(backend);
                        break;
                    }
                }
                match opened {
                    Some(b) => MountedArchive::Custom(b),
                    None => return Err("unknown archive format".to_string()),
                }
            }
        };
        let idx = self.mounts.len();
        self.resolve_misses.get_mut().clear();
        self.resolve_hits.get_mut().clear();
        self.dir_mount_cache.get_mut().clear();
        self.auto_plan.get_mut().take();
        self.local_list_cache.get_mut().clear();
        self.mounts.push(ArchiveMount {
            archive_path: name.to_string(),
            prefix: prefix.to_string(),
            archive,
        });
        Ok(idx)
    }

    fn auto_plan(&self) -> Rc<Vec<PlannedAuto>> {
        let cached = self.auto_plan.borrow().clone();
        if let Some(plan) = cached {
            return plan;
        }
        let mut plan = Vec::new();
        for ap in self.auto_paths.iter() {
            match ap {
                AutoEntry::Dir(prefix) => {
                    let local = self.local_dir_exists(prefix);
                    let mounts = self.prefix_archive_mounts(prefix);
                    if local || !mounts.is_empty() {
                        let mut stack = [0u8; 256];
                        let mut scratch = String::new();
                        let prefix_lower =
                            crate::filesystem::archive::lower_key(prefix, &mut stack, &mut scratch)
                                .to_string();
                        plan.push(PlannedAuto::Dir {
                            prefix: prefix.clone(),
                            prefix_lower,
                            local,
                            mounts,
                        });
                    }
                }
                AutoEntry::Archive(mount) => plan.push(PlannedAuto::Archive(*mount)),
                AutoEntry::ArchivePrefix { mount, prefix } => {
                    if self.prefix_archive_mounts(prefix).contains(mount) {
                        let mut stack = [0u8; 256];
                        let mut scratch = String::new();
                        let prefix_lower =
                            crate::filesystem::archive::lower_key(prefix, &mut stack, &mut scratch)
                                .to_string();
                        plan.push(PlannedAuto::ArchivePrefix {
                            mount: *mount,
                            prefix: prefix.clone(),
                            prefix_lower,
                        });
                    }
                }
            }
        }
        let rc = Rc::new(plan);
        *self.auto_plan.borrow_mut() = Some(rc.clone());
        self.dir_plan_cache.borrow_mut().clear();
        rc
    }

    /// Indices into `plan` of the auto-path entries that can possibly match a
    /// lookup whose parent directory (lowercased, relative to the archive
    /// root) is `parent_lower`. An Xp3 archive can only contain the candidate
    /// when it has an entry under the corresponding directory prefix.
    fn plan_candidates(
        &self,
        plan: &Rc<Vec<PlannedAuto>>,
        parent_lower: &str,
    ) -> Rc<Vec<usize>> {
        if let Some(v) = self.dir_plan_cache.borrow().get(parent_lower) {
            return v.clone();
        }
        let mut dir_key = String::with_capacity(parent_lower.len() + 1);
        if !parent_lower.is_empty() {
            dir_key.push_str(parent_lower);
            dir_key.push('/');
        }
        let mut out = Vec::new();
        for (i, ap) in plan.iter().enumerate() {
            let keep = match ap {
                PlannedAuto::Dir {
                    prefix_lower,
                    local,
                    mounts,
                    ..
                } => {
                    *local
                        || mounts.iter().any(|&m| match &self.mounts[m].archive {
                            MountedArchive::Xp3(a) => {
                                let mut k = String::with_capacity(prefix_lower.len() + dir_key.len());
                                k.push_str(prefix_lower);
                                k.push_str(&dir_key);
                                a.has_dir_prefix_lower(&k)
                            }
                            MountedArchive::Custom(_) => true,
                        })
                }
                PlannedAuto::Archive(m) => match &self.mounts[*m].archive {
                    MountedArchive::Xp3(a) => {
                        dir_key.is_empty() || a.has_dir_prefix_lower(&dir_key)
                    }
                    MountedArchive::Custom(_) => true,
                },
                PlannedAuto::ArchivePrefix {
                    mount,
                    prefix_lower,
                    ..
                } => match &self.mounts[*mount].archive {
                    MountedArchive::Xp3(a) => {
                        let mut k = String::with_capacity(prefix_lower.len() + dir_key.len());
                        k.push_str(prefix_lower);
                        k.push_str(&dir_key);
                        a.has_dir_prefix_lower(&k)
                    }
                    MountedArchive::Custom(_) => true,
                },
            };
            if keep {
                out.push(i);
            }
        }
        let rc = Rc::new(out);
        self.dir_plan_cache
            .borrow_mut()
            .insert(parent_lower.to_string(), rc.clone());
        rc
    }

    /// Mounts that may contain entries under `prefix` (a directory prefix
    /// ending with '/'), preserving mount order. Custom archives are always
    /// included since they have no directory-prefix index.
    fn prefix_archive_mounts(&self, prefix: &str) -> Rc<Vec<usize>> {
        if let Some(v) = self.dir_mount_cache.borrow().get(prefix) {
            return v.clone();
        }
        let mut mounts = Vec::new();
        for (i, m) in self.mounts.iter().enumerate() {
            let hit = match &m.archive {
                MountedArchive::Xp3(a) => a.has_dir_prefix(prefix),
                MountedArchive::Custom(_) => true,
            };
            if hit {
                mounts.push(i);
            }
        }
        let rc = Rc::new(mounts);
        self.dir_mount_cache
            .borrow_mut()
            .insert(prefix.to_string(), rc.clone());
        rc
    }

    fn local_dir_exists(&self, prefix: &str) -> bool {
        if let Some(&v) = self.local_dir_cache.borrow().get(prefix) {
            return v;
        }
        let dir = prefix.trim_end_matches('/');
        let exists = if dir.is_empty() {
            true
        } else {
            self.vfs.is_dir(&self.base_dir.join(dir))
        };
        self.local_dir_cache
            .borrow_mut()
            .insert(prefix.to_string(), exists);
        exists
    }

    /// Host filesystem backend handle (`NativeVfs` wrapped in `CachedVfs` by
    /// default; OPFS on the web build).
    pub fn vfs(&self) -> Arc<dyn Vfs> {
        self.vfs.clone()
    }

    /// Drop cached storage lookups (called after filesystem modifications).
    pub fn clear_caches(&mut self) {
        self.local_dir_cache.get_mut().clear();
        self.resolve_misses.get_mut().clear();
        self.resolve_hits.get_mut().clear();
        self.dir_mount_cache.get_mut().clear();
        self.auto_plan.get_mut().take();
        self.local_list_cache.get_mut().clear();
        self.image_cache.get_mut().clear();
        *self.image_cache_bytes.get_mut() = 0;
        self.psb_cache.get_mut().clear();
    }

    /// Normalise a storage name (strip base dir, `./`, leading slashes).
    pub fn normalize_name(&self, name: &str) -> String {
        self.strip_base(name)
    }

    /// Strip `base_dir` prefix or normalise relative paths.
    fn strip_base<'a>(&self, name: &'a str) -> String {
        self.strip_base_cow(name).into_owned()
    }

    /// Allocation-light variant of `strip_base`: borrows the input when no
    /// rewriting is needed.
    fn strip_base_cow<'a>(&self, name: &'a str) -> Cow<'a, str> {
        let mut s: Cow<'a, str> = if name.contains('\\') {
            Cow::Owned(name.replace('\\', "/"))
        } else {
            Cow::Borrowed(name)
        };
        // Games (KAG3/KAGEX) prepend `System.exePath` to `System.dataPath`
        // when the latter has no `:` (no drive letter, e.g. Android/Linux
        // absolute paths), producing `<base>//<base>savedata/file`. Strip the
        // base prefix repeatedly (with or without leading slash) and collapse
        // duplicate separators.
        let base_with = self.base_dir_str.as_str();
        let base_no_lead = base_with.trim_start_matches('/');
        loop {
            let before = s.len();
            if let Some(rest) = strip_prefix_ci(&s, base_with) {
                s = Cow::Owned(rest.to_string());
                continue;
            }
            let bytes = s.as_bytes();
            let mut start = 0usize;
            while bytes[start..].starts_with(b"./") {
                start += 2;
            }
            while bytes.get(start) == Some(&b'/') {
                start += 1;
            }
            if start > 0 {
                s = Cow::Owned(s[start..].to_string());
            }
            if let Some(rest) = strip_prefix_ci(&s, base_no_lead) {
                if rest.is_empty() || rest.starts_with('/') {
                    s = Cow::Owned(rest.to_string());
                    continue;
                }
            }
            if s.len() == before {
                break;
            }
        }
        if !s.as_bytes().windows(2).any(|w| w == b"//") {
            return s;
        }
        let mut out = String::with_capacity(s.len());
        let mut prev_slash = false;
        for c in s.chars() {
            if c == '/' {
                if prev_slash {
                    continue;
                }
                prev_slash = true;
            } else {
                prev_slash = false;
            }
            out.push(c);
        }
        Cow::Owned(out)
    }

    /// Loose files in `parent` (relative to the base directory, "" for the
    /// base directory itself), cached until the storage caches are invalidated.
    fn local_listing(&self, parent: &str) -> Rc<Vec<String>> {
        if let Some(v) = self.local_list_cache.borrow().get(parent) {
            return v.clone();
        }
        let dir = if parent.is_empty() {
            self.base_dir.clone()
        } else {
            self.base_dir.join(parent)
        };
        let names = Rc::new(self.vfs.list_dir(&dir).unwrap_or_default());
        self.local_list_cache
            .borrow_mut()
            .insert(parent.to_string(), names.clone());
        names
    }

    fn local_candidate(&self, rel: &str) -> Option<PathBuf> {
        if rel.is_empty() {
            return None;
        }
        let (parent, file) = match rel.rfind('/') {
            Some(i) => (&rel[..i], &rel[i + 1..]),
            None => ("", rel),
        };
        if file.is_empty() {
            return None;
        }
        let names = self.local_listing(parent);
        let listed = names.iter().any(|n| n == file)
            || (cfg!(windows) && names.iter().any(|n| n.eq_ignore_ascii_case(file)));
        if !listed {
            return None;
        }
        let p = self.base_dir.join(rel);
        if self.vfs.is_file(&p) {
            Some(p)
        } else {
            None
        }
    }

    /// Look for `rel` in an archive mount (trying mount prefix).
    fn archive_candidate(&self, mount_idx: usize, rel: &str) -> Option<(usize, String)> {
        let m = self.mounts.get(mount_idx)?;
        if m.prefix.is_empty() {
            return if m.archive.exists(rel) {
                Some((mount_idx, rel.to_string()))
            } else {
                None
            };
        }
        let name = format!("{}{}", m.prefix, rel);
        if m.archive.exists(&name) {
            Some((mount_idx, name))
        } else if m.archive.exists(rel) {
            Some((mount_idx, rel.to_string()))
        } else {
            None
        }
    }

    pub fn strip_lzfs(name: &str) -> Option<&str> {
        let s = name.strip_prefix("lzfs://")?;
        Some(s.strip_prefix("./").unwrap_or(s))
    }

    /// Split a `psb://<psbfile>/<key>` media name into (file, key).
    fn psb_parts(name: &str) -> Option<(String, String)> {
        let (scheme, rest) = name.split_once("://")?;
        if !scheme.eq_ignore_ascii_case("psb") {
            return None;
        }
        let rest = rest.strip_prefix("./").unwrap_or(rest);
        let (file, key) = rest.split_once('/')?;
        if file.is_empty() || key.is_empty() {
            return None;
        }
        Some((file.to_string(), key.to_string()))
    }

    /// Find (or lazily parse) the PSB file behind a `psb://` media domain.
    fn psb_lookup(
        &self,
        file: &str,
    ) -> Option<std::rc::Rc<crate::filesystem::psbfile::PsbFileData>> {
        let lk = file.to_lowercase();
        if let Some(d) = self.psb_cache.borrow().get(&lk) {
            return Some(d.clone());
        }
        let base = lk.rsplit('/').next().unwrap_or(&lk).to_string();
        if let Some(d) = self.psb_cache.borrow().get(&base) {
            return Some(d.clone());
        }
        // Read the underlying PSB through the normal (non-psb) storage path.
        let raw = self.read_plain(file)?;
        let parsed = std::rc::Rc::new(crate::filesystem::psbfile::PsbFileData::load(&raw)?);
        let mut cache = self.psb_cache.borrow_mut();
        cache.insert(lk, parsed.clone());
        cache.entry(base).or_insert_with(|| parsed.clone());
        Some(parsed)
    }

    /// Read a storage without consulting the `psb://` media.
    fn read_plain(&self, name: &str) -> Option<Vec<u8>> {
        let is_lzfs = Self::strip_lzfs(name).is_some();
        let found = self.resolve(name)?;
        let raw = match &found.location {
            Location::Local(p) => self.vfs.read(p).ok()?,
            Location::Archive { mount, name } => self.read_archive(*mount, name)?,
            Location::Psb { .. } => return None,
        };
        if is_lzfs && crate::filesystem::lz4::is_lz4_frame(&raw) {
            crate::filesystem::lz4::decompress_lz4_frame(&raw).ok()
        } else {
            Some(raw)
        }
    }

    pub fn resolve(&self, name: &str) -> Option<Found> {
        if let Some(hit) = self.resolve_hits.borrow().get(name) {
            return Some(hit.clone());
        }
        let found = self.resolve_uncached(name)?;
        if matches!(found.location, Location::Archive { .. }) {
            let mut hits = self.resolve_hits.borrow_mut();
            if hits.len() >= 16384 {
                hits.clear();
            }
            hits.insert(name.to_string(), found.clone());
        }
        Some(found)
    }

    fn resolve_uncached(&self, name: &str) -> Option<Found> {
        if self.resolve_misses.borrow().contains(name) {
            return None;
        }
        self.resolve_uncached_inner(name)
    }

    fn resolve_uncached_inner(&self, name: &str) -> Option<Found> {
        if let Some(inner) = Self::strip_lzfs(name) {
            return self.resolve(inner);
        }
        if let Some((file, key)) = Self::psb_parts(name) {
            let data = self.psb_lookup(&file)?;
            if data.resource(&key).is_some() {
                return Some(Found {
                    placed: format!("psb://{}/{}", file, key),
                    location: Location::Psb { file, key },
                });
            }
            return None;
        }
        let name_slash: Cow<str> = if name.contains('\\') {
            Cow::Owned(name.replace('\\', "/"))
        } else {
            Cow::Borrowed(name)
        };
        // Absolute path (Windows drive, or a POSIX path such as Android's
        // `/storage/...`): only an actual loose file resolves. Reference
        // `TVPGetPlacedPath` checks the file media first; a non-existent
        // absolute path must not fall through to the archive root (games test
        // for loose overlay files with `System.exePath + "name"` and treat a
        // hit from the archive as a different code path, e.g. a patch script
        // disabling `Scripts.execStorage` when `TextTagConverter.tjs` looks
        // present).
        let absolute = name_slash.starts_with('/')
            || name_slash.starts_with('\\')
            || (name_slash.len() >= 2 && name_slash.as_bytes()[1] == b':');
        if absolute {
            let p = PathBuf::from(name_slash.as_ref());
            if p.is_file() {
                return Some(Found {
                    placed: name_slash.to_string(),
                    location: Location::Local(p),
                });
            }
            // The absolute path may refer to our own base directory through a
            // different spelling (e.g. `/sdcard/...` vs canonicalized
            // `/storage/emulated/0/...`, or a doubled base prefix). Check the
            // normalized loose file under base_dir before giving up, but never
            // fall through to an archive root: games test for loose overlay
            // files via `System.exePath + "name"` and treat an archive hit as
            // a different code path (anti-tamper patch scripts).
            let rel = self.strip_base(&name_slash);
            let rel = rel.trim_start_matches('/');
            if !rel.is_empty() {
                let local = self.base_dir.join(rel);
                if local.is_file() {
                    return Some(Found {
                        placed: rel.to_string(),
                        location: Location::Local(local),
                    });
                }
            }
            return None;
        }
        // Explicit archive member name: "<archive>><member>" (as returned by
        // Storages.getPlacedPath for files inside an XP3 mount).
        if let Some((arc_part, inner)) = name_slash.split_once('>') {
            let inner_rel = inner.trim_start_matches('/');
            let arc_norm = self.strip_base(arc_part);
            let base_of = |s: &str| -> String { s.rsplit('/').next().unwrap_or(s).to_string() };
            for i in 0..self.mounts.len() {
                let mp = to_slash(&self.mounts[i].archive_path);
                let mp_rel = self.strip_base(&mp);
                let matched = mp.eq_ignore_ascii_case(&arc_part)
                    || mp.eq_ignore_ascii_case(&arc_norm)
                    || mp_rel.eq_ignore_ascii_case(&arc_norm)
                    || base_of(&mp).eq_ignore_ascii_case(&base_of(&arc_norm));
                if !matched {
                    continue;
                }
                if let Some((mount, entry_name)) = self.archive_candidate(i, inner_rel) {
                    return Some(Found {
                        location: Location::Archive {
                            mount,
                            name: entry_name,
                        },
                        placed: format!("{}>{}", self.mounts[mount].archive_path, inner_rel),
                    });
                }
                if self.mounts[i].archive.exists(inner_rel) {
                    return Some(Found {
                        location: Location::Archive {
                            mount: i,
                            name: inner_rel.to_string(),
                        },
                        placed: format!("{}>{}", self.mounts[i].archive_path, inner_rel),
                    });
                }
            }
        }
        let rel = self.strip_base_cow(&name_slash);
        let rel_ref: &str = rel.as_ref();
        let basename = rel_ref.rsplit('/').next().unwrap_or(rel_ref);
        let mut stack = [0u8; 256];
        let mut scratch = String::new();
        let rel_lower = crate::filesystem::archive::lower_key(rel_ref, &mut stack, &mut scratch);
        let mut base_stack = [0u8; 256];
        let mut base_scratch = String::new();
        let basename_lower = if basename != rel_ref {
            crate::filesystem::archive::lower_key(basename, &mut base_stack, &mut base_scratch)
        } else {
            rel_lower
        };
        let mut parent_stack = [0u8; 256];
        let mut parent_scratch = String::new();
        let parent_lower = match rel_ref.rfind('/') {
            Some(pos) => crate::filesystem::archive::lower_key(
                &rel_ref[..pos],
                &mut parent_stack,
                &mut parent_scratch,
            ),
            None => "",
        };
        // Reference `TVPGetPlacedPath` searches the current folder first:
        // for an archive project the project data archive's root is checked
        // before any auto path (so a patch archive cannot shadow root entries
        // of the main data archive); for a loose directory project the files
        // in the directory win.
        let abs_like = name_slash.starts_with('/')
            || name_slash.starts_with('\\')
            || (name_slash.len() >= 2 && name_slash.as_bytes()[1] == b':');
        if !abs_like {
            if let Some(mount) = self.project_archive {
                let entry = match &self.mounts[mount].archive {
                    MountedArchive::Xp3(a) => a.find_lower(rel_lower).map(|e| e.name.clone()),
                    MountedArchive::Custom(b) => b.find(rel_ref),
                };
                if let Some(entry_name) = entry {
                    return Some(Found {
                        placed: format!("{}>{}", self.mounts[mount].archive_path, rel_ref),
                        location: Location::Archive {
                            mount,
                            name: entry_name,
                        },
                    });
                }
            } else if self.local_dir_exists("") {
                if let Some(p) = self.local_candidate(rel_ref) {
                    return Some(Found {
                        placed: rel_ref.to_string(),
                        location: Location::Local(p),
                    });
                }
            }
        }
        let mut key_buf = String::new();
        // Later-added auto paths have higher priority.
        let plan = self.auto_plan();
        let candidates = self.plan_candidates(&plan, parent_lower);
        for &pi in candidates.iter().rev() {
            let ap = &plan[pi];
            match ap {
                PlannedAuto::Dir {
                    prefix,
                    prefix_lower,
                    local,
                    mounts,
                } => {
                    if *local {
                        let cand = format!("{}{}", prefix, rel_ref);
                        if let Some(p) = self.local_candidate(&cand) {
                            return Some(Found {
                                placed: cand,
                                location: Location::Local(p),
                            });
                        }
                    }
                    if mounts.is_empty() {
                        continue;
                    }
                    key_buf.clear();
                    key_buf.push_str(prefix_lower);
                    key_buf.push_str(rel_lower);
                    for &mount in mounts.iter() {
                        let entry = match &self.mounts[mount].archive {
                            MountedArchive::Xp3(a) => a.find_lower(&key_buf).map(|e| e.name.clone()),
                            MountedArchive::Custom(b) => {
                                let cand = format!("{}{}", prefix, rel_ref);
                                b.find(&cand)
                            }
                        };
                        if let Some(entry_name) = entry {
                            let placed =
                                format!("{}>{}{}", self.mounts[mount].archive_path, prefix, rel_ref);
                            return Some(Found {
                                location: Location::Archive {
                                    mount,
                                    name: entry_name,
                                },
                                placed,
                            });
                        }
                    }
                }
                PlannedAuto::Archive(mount) => {
                    let entry = match &self.mounts[*mount].archive {
                        MountedArchive::Xp3(a) => a.find_lower(rel_lower).map(|e| e.name.clone()),
                        MountedArchive::Custom(b) => b.find(rel_ref),
                    };
                    if let Some(entry_name) = entry {
                        let placed = format!("{}>{}", self.mounts[*mount].archive_path, rel_ref);
                        return Some(Found {
                            location: Location::Archive {
                                mount: *mount,
                                name: entry_name,
                            },
                            placed,
                        });
                    }
                }
                PlannedAuto::ArchivePrefix {
                    mount,
                    prefix,
                    prefix_lower,
                } => {
                    let mut hit: Option<(String, String)> = None;
                    key_buf.clear();
                    key_buf.push_str(prefix_lower);
                    key_buf.push_str(rel_lower);
                    match &self.mounts[*mount].archive {
                        MountedArchive::Xp3(a) => {
                            if let Some(e) = a.find_lower(&key_buf) {
                                hit = Some((e.name.clone(), format!("{}{}", prefix, rel_ref)));
                            } else if basename != rel_ref {
                                key_buf.clear();
                                key_buf.push_str(prefix_lower);
                                key_buf.push_str(basename_lower);
                                if let Some(e) = a.find_lower(&key_buf) {
                                    hit = Some((e.name.clone(), format!("{}{}", prefix, basename)));
                                }
                            }
                        }
                        MountedArchive::Custom(b) => {
                            let cand = format!("{}{}", prefix, rel_ref);
                            if let Some(entry_name) = b.find(&cand) {
                                hit = Some((entry_name, cand));
                            } else if basename != rel_ref {
                                let cand = format!("{}{}", prefix, basename);
                                if let Some(entry_name) = b.find(&cand) {
                                    hit = Some((entry_name, cand));
                                }
                            }
                        }
                    }
                    if let Some((entry_name, cand)) = hit {
                        let placed = format!("{}>{}", self.mounts[*mount].archive_path, cand);
                        return Some(Found {
                            location: Location::Archive {
                                mount: *mount,
                                name: entry_name,
                            },
                            placed,
                        });
                    }
                }
            }
        }
        if self.local_dir_exists("") {
            if let Some(p) = self.local_candidate(rel_ref) {
                return Some(Found {
                    placed: rel_ref.to_string(),
                    location: Location::Local(p),
                });
            }
        }
        for mount in 0..self.mounts.len() {
            let entry = match &self.mounts[mount].archive {
                MountedArchive::Xp3(a) => a.find_lower(rel_lower).map(|e| e.name.clone()),
                MountedArchive::Custom(b) => b.find(rel_ref),
            };
            if let Some(entry_name) = entry {
                let placed = format!("{}>{}", self.mounts[mount].archive_path, rel_ref);
                return Some(Found {
                    location: Location::Archive {
                        mount,
                        name: entry_name,
                    },
                    placed,
                });
            }
        }
        {
            let mut misses = self.resolve_misses.borrow_mut();
            if misses.len() >= 8192 {
                misses.clear();
            }
            misses.insert(name.to_string());
        }
        None
    }

    pub fn exists(&self, name: &str) -> bool {
        self.resolve(name).is_some()
    }

    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        let is_lzfs = Self::strip_lzfs(name).is_some();
        let found = self.resolve(name)?;
        let raw = match &found.location {
            Location::Local(p) => self.vfs.read(p).ok()?,
            Location::Archive { mount, name } => self.read_archive(*mount, name)?,
            Location::Psb { file, key } => return self.psb_lookup(file)?.resource(key),
        };
        if is_lzfs && crate::filesystem::lz4::is_lz4_frame(&raw) {
            crate::filesystem::lz4::decompress_lz4_frame(&raw).ok()
        } else {
            Some(raw)
        }
    }

    fn read_archive(&self, mount: usize, name: &str) -> Option<Vec<u8>> {
        let m = self.mounts.get(mount)?;
        let archive = match &m.archive {
            MountedArchive::Xp3(a) => a,
            MountedArchive::Custom(b) => return b.read(name),
        };
        let entry = archive.find(name)?;
        let mut filter = self.xp3_filter.borrow_mut();
        let filtered = filter.is_some();
        let result = if let Some(filter) = filter.as_mut() {
            let mut ctx = Value::Void;
            let file_name = normalize_in_archive_name(&entry.name);
            if let Err(e) = filter.content(&file_name, &m.archive_path, entry.org_size, &mut ctx) {
                eprintln!(
                    "[xp3filter] content filter failed for {}: {}",
                    file_name, e
                );
                return None;
            }
            archive.read_entry_filtered(entry, |hash, offset, chunk| {
                let mut info = Xp3ExtractionFilterInfo {
                    offset,
                    buffer: chunk,
                    file_hash: hash,
                    file_name: &file_name,
                };
                filter.extract(&mut info, &mut ctx)
            })
        } else {
            archive.read_entry(entry)
        };
        match result {
            Ok(bytes) => Some(bytes),
            Err(e) => {
                if filtered {
                    eprintln!("[xp3filter] failed to read {}: {}", name, e);
                }
                None
            }
        }
    }

    pub fn read_text(&self, name: &str) -> Option<String> {
        self.read_text_mode(name, "")
    }

    /// Decode raw storage bytes using the storage's configured text encoding.
    pub fn decode_text_bytes(&self, bytes: &[u8]) -> String {
        let enc = if self.text_encoding_explicit {
            Some(self.text_encoding.clone())
        } else {
            None
        };
        decode_text_file(bytes, enc.as_deref())
    }

    pub fn read_text_mode(&self, name: &str, mode: &str) -> Option<String> {
        let bytes = self.read(name)?;
        let enc = if self.text_encoding_explicit {
            Some(self.text_encoding.clone())
        } else {
            None
        };
        let slice: &[u8] = match parse_mode_offset(mode) {
            Some(off) if off <= bytes.len() => &bytes[off..],
            Some(_) => return None,
            None => &bytes[..],
        };
        Some(decode_text_file(slice, enc.as_deref()))
    }

    pub fn set_text_encoding(&mut self, name: &str) {
        self.text_encoding = name.to_string();
        self.text_encoding_explicit = true;
    }

    pub fn text_encoding(&self) -> String {
        self.text_encoding.clone()
    }

    /// Resolve to a loose filesystem path (None for archive members).
    pub fn local_accessible_path(&self, name: &str) -> Option<PathBuf> {
        match self.resolve(name) {
            Some(Found {
                location: Location::Local(p),
                ..
            }) => Some(p),
            _ => None,
        }
    }

    /// Drop the lookup and decode caches (called before and after filesystem
    /// mutations so neither stale misses nor stale directory listings survive).
    fn invalidate_lookup_caches(&self) {
        self.resolve_misses.borrow_mut().clear();
        self.resolve_hits.borrow_mut().clear();
        self.auto_plan.borrow_mut().take();
        self.local_list_cache.borrow_mut().clear();
        self.image_cache.borrow_mut().clear();
        *self.image_cache_bytes.borrow_mut() = 0;
    }

    pub fn delete_local(&self, name: &str) -> bool {
        self.invalidate_lookup_caches();
        let removed = match self.local_accessible_path(name) {
            Some(p) => self.vfs.remove_file(&p).is_ok(),
            None => false,
        };
        self.invalidate_lookup_caches();
        removed
    }

    pub fn copy_local(&self, from: &str, to: &str) -> bool {
        self.invalidate_lookup_caches();
        let Some(src) = self.local_accessible_path(from) else {
            return false;
        };
        let rel = self.strip_base(to);
        let dest = self.base_dir.join(rel);
        if let Some(parent) = dest.parent() {
            let _ = self.vfs.create_dir_all(parent);
        }
        let ok = self.vfs.copy(&src, &dest).is_ok();
        self.invalidate_lookup_caches();
        ok
    }

    pub fn move_local(&self, from: &str, to: &str) -> bool {
        self.invalidate_lookup_caches();
        let Some(src) = self.local_accessible_path(from) else {
            return false;
        };
        let rel = self.strip_base(to);
        let dest = self.base_dir.join(rel);
        if let Some(parent) = dest.parent() {
            let _ = self.vfs.create_dir_all(parent);
        }
        let ok = if self.vfs.copy(&src, &dest).is_ok() {
            let _ = self.vfs.remove_file(&src);
            true
        } else {
            false
        };
        self.invalidate_lookup_caches();
        ok
    }

    /// Write a local storage file (relative to the game directory). Archives
    /// stay read-only; writes always go to the loose filesystem.
    pub fn write(&self, name: &str, data: &[u8]) -> Result<(), String> {
        let rel = self.strip_base(name);
        let rel = rel.trim_start_matches('/');
        if rel.is_empty() {
            return Err("empty storage name".to_string());
        }
        let p = self.base_dir.join(rel);
        if let Some(parent) = p.parent() {
            self.vfs
                .create_dir_all(parent)
                .map_err(|e| format!("cannot create directory {}: {}", parent.display(), e))?;
        }
        self.invalidate_lookup_caches();
        let r = self
            .vfs
            .write(&p, data)
            .map_err(|e| format!("cannot write {}: {}", p.display(), e));
        self.invalidate_lookup_caches();
        r
    }

    /// Write a text storage file using the original `tTVPTextWriteStream`
    /// modes: plain UTF-16LE (with BOM), `z[N]` zlib-compressed stream,
    /// `c[N]` simple crypt stream.
    pub fn write_text_file(&self, name: &str, text: &str, mode: &str) -> Result<(), String> {
        let bytes = encode_text_stream(text, mode)?;
        let offset = parse_mode_offset(mode);
        if let Some(ofs) = offset {
            // "oN" update mode: write into the existing file at byte offset N
            // without truncating (used for KSD data appended to BMP thumbnails).
            let rel = self.strip_base(name);
            let rel = rel.trim_start_matches('/');
            if rel.is_empty() {
                return Err("empty storage name".to_string());
            }
            let p = self.base_dir.join(rel);
            let mut buf = self.vfs.read(&p).unwrap_or_default();
            if buf.len() < ofs {
                buf.resize(ofs, 0);
            }
            let end = ofs + bytes.len();
            if buf.len() < end {
                buf.resize(end, 0);
            }
            buf[ofs..end].copy_from_slice(&bytes);
            return self.write(name, &buf);
        }
        self.write(name, &bytes)
    }

    pub fn read_bin_mode(&self, name: &str, mode: &str) -> Option<Vec<u8>> {
        let bytes = self.read(name)?;
        match parse_mode_offset(mode) {
            Some(off) if off <= bytes.len() => Some(bytes[off..].to_vec()),
            Some(_) => Some(Vec::new()),
            None => Some(bytes),
        }
    }

    /// Write raw binary storage using the reference binary stream modes: no
    /// flags = truncate/write, `oN` = update an existing file at byte offset N.
    pub fn write_bin_file(&self, name: &str, data: &[u8], mode: &str) -> Result<(), String> {
        if let Some(ofs) = parse_mode_offset(mode) {
            let rel = self.strip_base(name);
            let rel = rel.trim_start_matches('/');
            if rel.is_empty() {
                return Err("empty storage name".to_string());
            }
            let p = self.base_dir.join(rel);
            let mut buf = self
                .vfs
                .read(&p)
                .map_err(|_| format!("Cannot open storage {}", name))?;
            if buf.len() < ofs {
                buf.resize(ofs, 0);
            }
            let end = ofs + data.len();
            if buf.len() < end {
                buf.resize(end, 0);
            }
            buf[ofs..end].copy_from_slice(data);
            return self.write(name, &buf);
        }
        self.write(name, data)
    }

    pub fn add_auto_path(&mut self, path: &str) {
        self.resolve_misses.get_mut().clear();
        self.resolve_hits.get_mut().clear();
        self.auto_plan.get_mut().take();
        self.local_list_cache.get_mut().clear();
        self.image_cache.get_mut().clear();
        *self.image_cache_bytes.get_mut() = 0;
        let p = to_slash(path.trim());
        if p.is_empty() {
            return;
        }
        if let Some(gt) = p.find('>') {
            // Archive auto path: "<archive>>" (whole archive) or
            // "<archive>><in-archive-prefix>/" (original TVPAddAutoPath).
            let arc_part = p[..gt].to_string();
            let prefix_part = &p[gt + 1..];
            let arc_rel = self.strip_base(&arc_part);
            let mut prefix = normalize_in_archive_name(prefix_part);
            while prefix.starts_with('/') {
                prefix.remove(0);
            }
            if !prefix.is_empty() && !prefix.ends_with('/') {
                prefix.push('/');
            }
            let dup = self.auto_paths.iter().any(|e| match e {
                AutoEntry::Archive(idx) => {
                    prefix.is_empty() && self.mounts[*idx].archive_path == arc_rel
                }
                AutoEntry::ArchivePrefix { mount, prefix: pfx } => {
                    !prefix.is_empty()
                        && self.mounts[*mount].archive_path == arc_rel
                        && *pfx == prefix
                }
                _ => false,
            });
            if dup {
                return;
            }
            let mount_idx = if let Some(i) = self
                .mounts
                .iter()
                .position(|m| m.archive_path.eq_ignore_ascii_case(&arc_rel))
            {
                i
            } else {
                let archive_file = if Path::new(&arc_part).is_absolute() {
                    PathBuf::from(&arc_part)
                } else {
                    self.base_dir.join(&arc_rel)
                };
                match self.mount_archive_file(&arc_rel, "", &archive_file) {
                    Ok(i) => i,
                    Err(_) => return,
                }
            };
            if prefix.is_empty() {
                self.auto_paths.push(AutoEntry::Archive(mount_idx));
            } else {
                self.auto_paths.push(AutoEntry::ArchivePrefix {
                    mount: mount_idx,
                    prefix,
                });
            }
        } else {
            let rel = self.strip_base(&p);
            let mut dir = rel;
            if !dir.ends_with('/') {
                dir.push('/');
            }
            // Original TVPAddAutoPath ignores duplicate entries (keeping the
            // original position, which is what lets patch.xp3 override
            // directories re-added later by game scripts).
            if self.auto_paths.iter().any(|e| matches!(e, AutoEntry::Dir(d) if *d == dir)) {
                return;
            }
            // Directory auto paths don't need to exist at add time.
            self.auto_paths.push(AutoEntry::Dir(dir));
        }
    }

    pub fn remove_auto_path(&mut self, path: &str) {
        self.resolve_misses.get_mut().clear();
        self.resolve_hits.get_mut().clear();
        self.auto_plan.get_mut().take();
        self.local_list_cache.get_mut().clear();
        self.image_cache.get_mut().clear();
        *self.image_cache_bytes.get_mut() = 0;
        let p = to_slash(path.trim());
        let rel = self.strip_base(&p);
        let single_spec = p.strip_suffix('>').unwrap_or(&p).to_string();
        let archive_prefix_spec = p.find('>').map(|gt| {
            let arc_rel = self.strip_base(&p[..gt]);
            let mut pfx = normalize_in_archive_name(&p[gt + 1..]);
            while pfx.starts_with('/') {
                pfx.remove(0);
            }
            if !pfx.is_empty() && !pfx.ends_with('/') {
                pfx.push('/');
            }
            (arc_rel, pfx)
        });
        self.auto_paths.retain(|e| match e {
            AutoEntry::Dir(d) => {
                let mut pd = p.clone();
                if !pd.ends_with('/') {
                    pd.push('/');
                }
                let mut rd = rel.clone();
                if !rd.ends_with('/') {
                    rd.push('/');
                }
                *d != pd && *d != rd
            }
            AutoEntry::Archive(idx) => {
                let ap = &self.mounts[*idx].archive_path;
                ap != &single_spec && ap != &rel
            }
            AutoEntry::ArchivePrefix { mount, prefix } => {
                let ap = &self.mounts[*mount].archive_path;
                if ap == &rel || ap == &single_spec {
                    return false;
                }
                match &archive_prefix_spec {
                    Some((arc_rel, pfx)) => !(*arc_rel == *ap && *pfx == *prefix),
                    None => true,
                }
            }
        });
    }

    pub fn get_placed_path(&self, name: &str) -> String {
        self.resolve(name).map(|f| f.placed).unwrap_or_default()
    }

    pub fn get_full_path(&self, name: &str) -> String {
        match self.resolve(name) {
            Some(Found {
                location: Location::Local(p),
                ..
            }) => to_slash(&p.to_string_lossy()),
            Some(f) => f.placed,
            None => {
                let rel = self.strip_base(name);
                format!("{}{}", self.base_dir_str, rel)
            }
        }
    }

    pub fn get_local_name(path: &str) -> String {
        let s = to_slash(path);
        // For archives "archive>name", the local name is the part after '>'.
        let s = match s.rfind('>') {
            Some(i) => s[i + 1..].to_string(),
            None => s,
        };
        match s.rfind('/') {
            Some(i) => s[i + 1..].to_string(),
            None => s,
        }
    }

    pub fn extract_storage_name(storage: &str) -> String {
        let s = to_slash(storage);
        let s = match s.rfind('>') {
            Some(i) => s[i + 1..].to_string(),
            None => s,
        };
        match s.rfind('/') {
            Some(i) => s[i + 1..].to_string(),
            None => s,
        }
    }

    pub fn extract_storage_path(storage: &str) -> String {
        let s = to_slash(storage);
        let (head, tail) = match s.rfind('>') {
            Some(i) => (&s[..=i], &s[i + 1..]),
            None => ("", &s[..]),
        };
        match tail.rfind('/') {
            Some(i) => format!("{}{}", head, &tail[..=i]),
            None => head.to_string(),
        }
    }

    pub fn chop_storage_ext(name: &str) -> String {
        let s = to_slash(name);
        let (dir, file) = match s.rfind('/') {
            Some(i) => (&s[..=i], &s[i + 1..]),
            None => ("", &s[..]),
        };
        match file.rfind('.') {
            Some(i) if i > 0 => format!("{}{}", dir, &file[..i]),
            _ => s,
        }
    }

    pub fn extract_storage_ext(name: &str) -> String {
        let file = Self::get_local_name(name);
        match file.rfind('.') {
            Some(i) if i > 0 => file[i..].to_string(),
            _ => String::new(),
        }
    }
}

/// Encode text using the reference `tTVPTextWriteStream` modes.
pub fn encode_text_stream(text: &str, mode: &str) -> Result<Vec<u8>, String> {
    let has_z = mode.contains('z');
        let has_c = mode.contains('c');
        let offset = parse_mode_offset(mode);
        let _ = offset;
        let mut units: Vec<u16> = text.encode_utf16().collect();
        let bytes: Vec<u8> = if has_z {
            let mut level: Option<u32> = None;
            if let Some(pos) = mode.find('z') {
                let b = mode.as_bytes();
                if pos + 1 < b.len() && b[pos + 1].is_ascii_digit() {
                    level = Some((b[pos + 1] - b'0') as u32);
                }
            }
            let mut payload = Vec::with_capacity(units.len() * 2);
            for u in &units {
                payload.extend_from_slice(&u.to_le_bytes());
            }
            let comp_level = match level {
                Some(l) => flate2::Compression::new(l),
                None => flate2::Compression::default(),
            };
            use std::io::Write as _;
            let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), comp_level);
            enc.write_all(&payload)
                .map_err(|e| format!("compression failed: {}", e))?;
            let comp = enc
                .finish()
                .map_err(|e| format!("compression failed: {}", e))?;
            let mut bytes = Vec::with_capacity(21 + comp.len());
            bytes.extend_from_slice(&[0xfe, 0xfe, 0x02, 0xff, 0xfe]);
            bytes.extend_from_slice(&(comp.len() as u64).to_le_bytes());
            bytes.extend_from_slice(&(payload.len() as u64).to_le_bytes());
            bytes.extend_from_slice(&comp);
            bytes
        } else if has_c {
            let mut crypt_mode: u8 = 1;
            if let Some(pos) = mode.find('c') {
                let b = mode.as_bytes();
                if pos + 1 < b.len() && b[pos + 1].is_ascii_digit() {
                    crypt_mode = b[pos + 1] - b'0';
                }
            }
            let mut bytes = Vec::with_capacity(5 + units.len() * 2);
            bytes.extend_from_slice(&[0xfe, 0xfe, crypt_mode, 0xff, 0xfe]);
            if crypt_mode == 1 {
                for u in units.iter_mut() {
                    *u = ((*u & 0xaaaa) >> 1) | ((*u & 0x5555) << 1);
                }
            } else if crypt_mode == 0 {
                for u in units.iter_mut() {
                    let ch = *u;
                    if ch >= 0x20 {
                        *u = ch ^ (((ch & 0xfe) << 8) ^ 1);
                    }
                }
            }
            for u in &units {
                bytes.extend_from_slice(&u.to_le_bytes());
            }
            bytes
        } else {
            let mut bytes = Vec::with_capacity(2 + units.len() * 2);
            bytes.extend_from_slice(&[0xff, 0xfe]);
            for u in &units {
                bytes.extend_from_slice(&u.to_le_bytes());
            }
            bytes
        };
    Ok(bytes)
}

/// Parse the original text-stream `oN` mode (byte offset for update/read).
fn parse_mode_offset(mode: &str) -> Option<usize> {
    let b = mode.as_bytes();
    let pos = b.iter().position(|&c| c == b'o')?;
    let mut n = 0usize;
    let mut i = pos + 1;
    while i < b.len() && b[i].is_ascii_digit() {
        n = n.saturating_mul(10).saturating_add((b[i] - b'0') as usize);
        i += 1;
    }
    Some(n)
}

/// Decode text with an optional explicit encoding name (TJS default encoding).
/// Decode a text storage file, handling Kirikiri compressed text streams
/// (original tTVPTextReadStream: header `fe fe 02 ff fe`, compressed u64 LE,
/// uncompressed u64 LE, raw zlib payload containing UTF-16LE text).
pub fn decode_text_file(bytes: &[u8], encoding: Option<&str>) -> String {
    if bytes.len() >= 5 && bytes[0] == 0xfe && bytes[1] == 0xfe && bytes[3] == 0xff && bytes[4] == 0xfe
    {
        match bytes[2] {
            2 if bytes.len() >= 21 => {
                let compressed =
                    u64::from_le_bytes(bytes[5..13].try_into().unwrap_or([0; 8])) as usize;
                let uncompressed =
                    u64::from_le_bytes(bytes[13..21].try_into().unwrap_or([0; 8])) as usize;
                let end = 21usize.saturating_add(compressed);
                if end <= bytes.len() && uncompressed <= (1usize << 30) {
                    use std::io::Read;
                    let mut out = Vec::with_capacity(uncompressed);
                    if flate2::read::ZlibDecoder::new(&bytes[21..end])
                        .read_to_end(&mut out)
                        .is_ok()
                    {
                        let (cow, _, _) = encoding_rs::UTF_16LE.decode(&out);
                        return cow.into_owned();
                    }
                }
            }
            1 => {
                let units: Vec<u16> = bytes[5..]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .map(|u| ((u & 0xaaaa) >> 1) | ((u & 0x5555) << 1))
                    .collect();
                return String::from_utf16_lossy(&units);
            }
            0 => {
                let units: Vec<u16> = bytes[5..]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .map(|ch| {
                        if ch >= 0x20 {
                            ch ^ (((ch & 0xfe) << 8) ^ 1)
                        } else {
                            ch
                        }
                    })
                    .collect();
                return String::from_utf16_lossy(&units);
            }
            _ => {}
        }
    }
    decode_text_with(bytes, encoding)
}

pub fn decode_text_with(bytes: &[u8], encoding: Option<&str>) -> String {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    if bytes.starts_with(&[0xFF, 0xFE]) && bytes.len() >= 2 {
        let (cow, _, _) = encoding_rs::UTF_16LE.decode(&bytes[2..]);
        return cow.into_owned();
    }
    if bytes.starts_with(&[0xFE, 0xFF]) && bytes.len() >= 2 {
        let (cow, _, _) = encoding_rs::UTF_16BE.decode(&bytes[2..]);
        return cow.into_owned();
    }
    if let Some(enc) = encoding {
        let norm: String = enc
            .to_lowercase()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect();
        let cs = match norm.as_str() {
            "utf8" => Some(encoding_rs::UTF_8),
            "shiftjis" | "sjis" | "cp932" | "ms932" | "windows31j" => {
                Some(encoding_rs::SHIFT_JIS)
            }
            "utf16" | "utf16le" => Some(encoding_rs::UTF_16LE),
            "utf16be" => Some(encoding_rs::UTF_16BE),
            "eucjp" => Some(encoding_rs::EUC_JP),
            "gbk" | "gb2312" | "cp936" | "ms936" | "windows936" | "euccn" => {
                Some(encoding_rs::GBK)
            }
            "gb18030" => Some(encoding_rs::GB18030),
            _ => None,
        };
        if let Some(cs) = cs {
            let (cow, _, _) = cs.decode(bytes);
            return cow.into_owned();
        }
    }
    decode_text(bytes)
}

/// Decode text data the way Kirikiri does: BOMs first, UTF-8, then Shift-JIS.
pub fn decode_text(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    if bytes.starts_with(&[0xFF, 0xFE]) && bytes.len() >= 2 {
        let (cow, _, _) = encoding_rs::UTF_16LE.decode(&bytes[2..]);
        return cow.into_owned();
    }
    if bytes.starts_with(&[0xFE, 0xFF]) && bytes.len() >= 2 {
        let (cow, _, _) = encoding_rs::UTF_16BE.decode(&bytes[2..]);
        return cow.into_owned();
    }
    // UTF-16LE without a usable BOM: some repacked loose scripts lost their
    // BOM (turned into U+FFFD bytes by an editor) but the body is still
    // UTF-16LE (e.g. a repacked `patch.tjs`). Detect a sustained ASCII+NUL
    // run and decode from its start.
    if let Some(off) = detect_utf16le_no_bom(bytes) {
        let (cow, _, _) = encoding_rs::UTF_16LE.decode(&bytes[off..]);
        return cow.into_owned();
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let (cow, _, _) = encoding_rs::SHIFT_JIS.decode(bytes);
    cow.into_owned()
}

/// Find the start of a UTF-16LE ASCII run (`b'\0'` high bytes) within the
/// first few bytes. Returns the byte offset of the run.
fn detect_utf16le_no_bom(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 24 {
        return None;
    }
    for off in 0..=8usize {
        let units = (bytes.len() - off) / 2;
        let probe = units.min(48);
        if probe < 6 {
            continue;
        }
        let mut good = 0usize;
        let mut lead = 0usize;
        for i in 0..probe {
            let lo = bytes[off + 2 * i];
            let hi = bytes[off + 2 * i + 1];
            let ok = hi == 0 && (lo >= 0x09 || lo == 0x0a || lo == 0x0d);
            if ok {
                good += 1;
                if good == i + 1 {
                    lead += 1;
                }
            }
        }
        if lead >= 6 && good * 100 >= probe * 80 && good * 4 >= units * 2 {
            return Some(off);
        }
    }
    None
}

/// Decode an image from storage bytes. Uses `crate::image` first (PNG/JPEG/BMP),
/// then the `image` crate for WebP/GIF and other formats.
pub fn decode_image_bytes(bytes: &[u8]) -> Result<crate::media::image::ImageRgba, String> {
    if let Ok(img) = crate::media::image::decode_image(bytes) {
        return Ok(img);
    }
    decode_image_bytes_fallback(bytes)
}

fn decode_image_bytes_fallback(bytes: &[u8]) -> Result<crate::media::image::ImageRgba, String> {
    let dynimg = image::load_from_memory(bytes).map_err(|e| format!("image decode failed: {}", e))?;
    let rgba = dynimg.to_rgba8();
    let (w, h) = rgba.dimensions();
    Ok(crate::media::image::ImageRgba {
        width: w,
        height: h,
        pixels: rgba.into_raw(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_game_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "krkr-storage-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn strip_base_handles_doubled_base_prefix() {
        let dir = temp_game_dir("strip");
        let sm = StorageManager::open(&dir).unwrap();
        let base = sm.base_dir_str.clone();
        // KAG3/KAGEX: `System.exePath + System.dataPath` when dataPath has no ':'.
        let doubled = format!("{}{}savedata//datasc.ksd", base, base);
        assert_eq!(sm.strip_base(&doubled), "savedata/datasc.ksd");
        assert_eq!(
            sm.strip_base(&format!("{}savedata/datasc.ksd", base)),
            "savedata/datasc.ksd"
        );
        assert_eq!(sm.strip_base("savedata/datasc.ksd"), "savedata/datasc.ksd");
        assert_eq!(sm.strip_base("./savedata//savecheck"), "savedata/savecheck");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn doubled_save_path_reads_and_writes_savedata() {
        let dir = temp_game_dir("save");
        fs::create_dir_all(dir.join("savedata")).unwrap();
        fs::write(dir.join("savedata").join("datasc.ksd"), b"old").unwrap();
        let sm = StorageManager::open(&dir).unwrap();
        let base = sm.base_dir_str.clone();
        let doubled = format!("{}{}savedata//datasc.ksd", base, base);
        assert_eq!(sm.read(&doubled), Some(b"old".to_vec()));
        let expected = fs::canonicalize(dir.join("savedata").join("datasc.ksd")).unwrap();
        assert_eq!(sm.local_accessible_path(&doubled), Some(expected));
        sm.write(&doubled, b"new").unwrap();
        assert_eq!(fs::read(dir.join("savedata").join("datasc.ksd")).unwrap(), b"new");
        assert_eq!(sm.read(&doubled), Some(b"new".to_vec()));
        let entries: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(entries, vec!["savedata".to_string()]);
        let _ = fs::remove_dir_all(&dir);
    }
    use crate::filesystem::vfs::MemoryVfs;

    #[test]
    fn memory_vfs_storage_roundtrip() {
        let vfs = Arc::new(MemoryVfs::new());
        let sm = StorageManager::open_with(Path::new("/mem"), vfs).unwrap();
        assert!(sm.read("savedata/a.bin").is_none());
        sm.write("savedata/a.bin", b"hello").unwrap();
        assert!(sm.exists("savedata/a.bin"));
        assert_eq!(sm.read("savedata/a.bin").unwrap(), b"hello");
        assert_eq!(sm.read_text("savedata/a.bin").unwrap(), "hello");
        assert!(sm.move_local("savedata/a.bin", "savedata/b.bin"));
        assert!(!sm.exists("savedata/a.bin"));
        assert_eq!(sm.read("savedata/b.bin").unwrap(), b"hello");
        assert!(sm.delete_local("savedata/b.bin"));
        assert!(sm.read("savedata/b.bin").is_none());
    }

    /// Minimal XP3 with one raw (stored) entry.
    fn tiny_xp3(name: &str, content: &[u8]) -> Vec<u8> {
        let chunk = |tag: &[u8; 4], payload: &[u8]| -> Vec<u8> {
            let mut v = Vec::new();
            v.extend_from_slice(tag);
            v.extend_from_slice(&(payload.len() as u64).to_le_bytes());
            v.extend_from_slice(payload);
            v
        };
        let file_data_off = (11 + 8) as u64;
        let mut info = Vec::new();
        info.extend_from_slice(&0u32.to_le_bytes());
        info.extend_from_slice(&(content.len() as u64).to_le_bytes());
        info.extend_from_slice(&(content.len() as u64).to_le_bytes());
        let units: Vec<u16> = name.encode_utf16().collect();
        info.extend_from_slice(&(units.len() as u16).to_le_bytes());
        for u in &units {
            info.extend_from_slice(&u.to_le_bytes());
        }
        let mut segm = Vec::new();
        segm.extend_from_slice(&0u32.to_le_bytes());
        segm.extend_from_slice(&file_data_off.to_le_bytes());
        segm.extend_from_slice(&(content.len() as u64).to_le_bytes());
        segm.extend_from_slice(&(content.len() as u64).to_le_bytes());
        let mut file_payload = Vec::new();
        file_payload.extend(chunk(b"info", &info));
        file_payload.extend(chunk(b"segm", &segm));
        let index = chunk(b"File", &file_payload);
        let mut xp3 = Vec::new();
        xp3.extend_from_slice(crate::filesystem::archive::XP3_MAGIC);
        let index_off = 11 + 8 + content.len() as u64;
        xp3.extend_from_slice(&index_off.to_le_bytes());
        xp3.extend_from_slice(content);
        xp3.push(0u8);
        xp3.extend_from_slice(&(index.len() as u64).to_le_bytes());
        xp3.extend_from_slice(&index);
        xp3
    }

    #[test]
    fn directory_boot_finds_main_archive_not_named_data_xp3() {
        let vfs = Arc::new(MemoryVfs::new());
        // Main archive with an arbitrary name, plus a patch overlay (which is
        // not a valid standalone archive) and an unrelated resource archive.
        vfs.insert(
            &PathBuf::from("/game/main.xp3"),
            tiny_xp3("startup.tjs", b"global.main = 1;"),
        );
        vfs.insert(
            &PathBuf::from("/game/res.xp3"),
            tiny_xp3("bg.png", b"not a startup archive"),
        );
        vfs.insert(&PathBuf::from("/game/patch.xp3"), b"garbage".to_vec());
        let sm = StorageManager::open_with(Path::new("/game"), vfs.clone()).unwrap();
        assert_eq!(sm.read("startup.tjs").unwrap(), b"global.main = 1;");

        let picked = pick_main_archive(vfs.as_ref(), Path::new("/game")).unwrap();
        assert_eq!(picked, PathBuf::from("/game/main.xp3"));

        // data.xp3 still wins when present.
        let vfs2 = Arc::new(MemoryVfs::new());
        vfs2.insert(&PathBuf::from("/g/data.xp3"), tiny_xp3("startup.tjs", b"d"));
        vfs2.insert(&PathBuf::from("/g/aaa.xp3"), tiny_xp3("startup.tjs", b"a"));
        let sm2 = StorageManager::open_with(Path::new("/g"), vfs2.clone()).unwrap();
        assert_eq!(sm2.read("startup.tjs").unwrap(), b"d");
        assert_eq!(
            pick_main_archive(vfs2.as_ref(), Path::new("/g")).unwrap(),
            PathBuf::from("/g/data.xp3")
        );
    }

    #[test]
    fn cached_vfs_savedata_roundtrip_via_storage_manager() {
        let cached: Arc<dyn Vfs> = Arc::new(CachedVfs::new(Arc::new(MemoryVfs::new()), 64 * 1024));
        let sm = StorageManager::open_with(Path::new("/game"), cached).unwrap();
        // Initial save, read back (populates the file cache).
        sm.write("savedata/datasc.ksd", b"save1").unwrap();
        assert_eq!(sm.read("savedata/datasc.ksd").unwrap(), b"save1");
        // Overwriting the save must be visible immediately.
        sm.write("savedata/datasc.ksd", b"save2").unwrap();
        assert_eq!(sm.read("savedata/datasc.ksd").unwrap(), b"save2");
        // Atomic save flow: write a temp file, then rename via move_local.
        sm.write("savedata/tmp.ksd", b"save3").unwrap();
        assert_eq!(sm.read("savedata/tmp.ksd").unwrap(), b"save3");
        assert!(sm.move_local("savedata/tmp.ksd", "savedata/slot1.ksd"));
        assert_eq!(sm.read("savedata/slot1.ksd").unwrap(), b"save3");
        assert!(!sm.exists("savedata/tmp.ksd"));
        // Deleting a slot clears both storage and cache.
        assert!(sm.delete_local("savedata/slot1.ksd"));
        assert!(!sm.exists("savedata/slot1.ksd"));
    }

}
