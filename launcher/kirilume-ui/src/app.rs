//! The eframe application: library / history / settings views, the in-window
//! game view (canvas texture + host-UI modals) and all user actions.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::TryRecvError;
use crate::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Layout, Margin, Pos2, Rect, RichText, Sense,
    Stroke, StrokeKind, TextureHandle, TextureOptions, UiBuilder, Vec2,
};
use crate::core::{now_unix, Game, HistoryEntry, LauncherCore, ScanDir, Settings, Stats};
use crate::engine::{self, EngineCommand, EngineSession, HostUiAnswer, HostUiRequest, UiMenuItem};
use crate::gesture::{ClickButton, GestureAction, TouchMouse};
use crate::host_ui as hud;
use crate::theme;
use crate::touch_gesture::TouchGesture;
use crate::vinput::{self, TouchClaim, TouchClaims, VirtualKeyboard, VInputPrefs};
use crate::vpanel::{self, VPanelState, VUiOutcome};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    Library,
    History,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Recent,
    Title,
    Playtime,
    Added,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Success,
    Error,
    Info,
}

struct Toast {
    kind: ToastKind,
    text: String,
    expires: Instant,
}

struct RunningGame {
    game_id: i64,
    session_id: i64,
    title: String,
    session: EngineSession,
    texture: Option<TextureHandle>,
    /// Canvas uploaded straight into a wgpu texture registered with egui
    /// (skips the per-frame ColorImage allocation + egui texture delta).
    #[cfg(not(target_arch = "wasm32"))]
    native_tex: Option<(u32, u32, eframe::wgpu::Texture, egui::TextureId)>,
    frame_size: (u32, u32),
    started_at: i64,
}

impl RunningGame {
    fn texture_id(&self) -> Option<egui::TextureId> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            if let Some((_, _, _, id)) = &self.native_tex {
                return Some(*id);
            }
        }
        self.texture.as_ref().map(|t| t.id())
    }
}

#[cfg(not(target_arch = "wasm32"))]
type GameRenderState<'a> = Option<&'a eframe::egui_wgpu::RenderState>;
#[cfg(target_arch = "wasm32")]
type GameRenderState<'a> = Option<&'a ()>;

struct DetailState {
    game_id: i64,
    title: String,
    tags_text: String,
    target_text: String,
    engine_override: String,
    confirm_remove: bool,
    status: Option<String>,
}

pub struct LauncherApp {
    core: LauncherCore,
    data_dir: PathBuf,
    view: View,
    games: Vec<Game>,
    history: Vec<HistoryEntry>,
    stats: Stats,
    settings: Settings,
    search: String,
    sort: SortKey,
    covers: HashMap<i64, Option<TextureHandle>>,
    detail: Option<DetailState>,
    show_add: bool,
    add_path: String,
    add_depth: u32,
    running: Option<RunningGame>,
    host_ui: Option<hud::HostUiDialog>,
    toasts: Vec<Toast>,
    /// Settings page: external engine override edit buffer.
    settings_krkr_bin: String,
    /// Scripted end-to-end self test (enabled with KIRILUME_SELFTEST=<game title>).
    selftest: Option<SelfTest>,
    /// True for the frame in which a host-UI modal was answered: its input
    /// events (the click / Back key that confirmed it) must not leak into the
    /// game in the same frame.
    block_input_frame: bool,
    /// Virtual touchpad (gesture mouse); active only while `vprefs.mouse_on`.
    touch_mouse: TouchMouse,
    /// Persisted virtual controls preferences (keyboard/mouse toggles, layout).
    vprefs: VInputPrefs,
    /// Virtual keyboard runtime state (pressed keys, edit-layout selection).
    vkeys: VirtualKeyboard,
    /// Virtual controls overlay UI state (settings / picker / edit / IME).
    vpanel: VPanelState,
    /// Which handler owns each finger currently on the game view (Android).
    touch_claims: TouchClaims,
    /// Touch-mode gestures (virtual mouse off): tap / drag / hold / wheel / menu.
    touch_gesture: TouchGesture,
    /// Session-relative clock for gesture timestamps.
    session_clock: Instant,
    /// Android: shared-storage read permission state (always granted off Android).
    file_access: bool,
    /// Android: last time the permission state was polled (throttles JNI checks).
    file_access_checked: Option<Instant>,
    /// Android: whether the system grant UI was already opened automatically.
    file_access_prompted: bool,
    /// Android: what the system file / folder picker currently under way is
    /// for (`None` = nothing in flight).
    #[cfg(target_os = "android")]
    android_pick: Option<AndroidPickPurpose>,
}

/// What a launched Android system picker result should be used for.
#[cfg(target_os = "android")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum AndroidPickPurpose {
    /// Pick an `.xp3` file to add to the library.
    AddFile,
    /// Pick a new launch target for an existing game.
    ChangeTarget(i64),
    /// Pick a folder to fill the add dialog's scan path.
    ScanFolder,
}

pub struct SelfTest {
    stage: u8,
    menu_sent: bool,
    last: Instant,
}

impl LauncherApp {
    pub fn new(ctx: &egui::Context) -> Self {
        theme::install_fonts(ctx);
        theme::apply(ctx);
        let data_dir = data_dir();
        let _ = std::fs::create_dir_all(&data_dir);
        let vprefs = VInputPrefs::load(&data_dir);
        let core = LauncherCore::open(data_dir.join("launcher.json"), data_dir.join("covers"))
            .expect("无法打开启动器数据");
        let mut app = Self {
            settings: core.settings().clone(),
            games: core.list_games(),
            history: core.history(300),
            stats: core.stats(now_unix()),
            settings_krkr_bin: core.settings().krkr_bin.clone(),
            core,
            data_dir,
            view: View::Library,
            search: String::new(),
            sort: SortKey::Recent,
            covers: HashMap::new(),
            detail: None,
            show_add: false,
            add_path: default_scan_path(),
            add_depth: 2,
            running: None,
            host_ui: None,
            toasts: Vec::new(),
            block_input_frame: false,
            touch_mouse: TouchMouse::new(),
            vprefs,
            vkeys: VirtualKeyboard::new(),
            vpanel: VPanelState::default(),
            touch_claims: TouchClaims::new(),
            touch_gesture: TouchGesture::new(),
            session_clock: Instant::now(),
            file_access: crate::file_access_granted(),
            file_access_checked: None,
            file_access_prompted: false,
            #[cfg(target_os = "android")]
            android_pick: None,
            selftest: std::env::var("KIRILUME_SELFTEST")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(|_| SelfTest {
                    stage: 0,
                    menu_sent: false,
                    last: Instant::now(),
                }),
        };
        app.refresh();
        app
    }

    fn refresh(&mut self) {
        self.games = self.core.list_games();
        self.history = self.core.history(300);
        self.stats = self.core.stats(now_unix());
        self.settings = self.core.settings().clone();
    }

    fn toast(&mut self, kind: ToastKind, text: impl Into<String>) {
        let ttl = if kind == ToastKind::Error { 6 } else { 4 };
        self.toasts.push(Toast {
            kind,
            text: text.into(),
            expires: Instant::now() + Duration::from_secs(ttl),
        });
    }

    fn start_game(&mut self, ctx: &egui::Context, game_id: i64) {
        if self.running.is_some() {
            self.toast(ToastKind::Info, "当前已有游戏在运行，请先退出正在运行的游戏");
            return;
        }
        let Some(game) = self.games.iter().find(|g| g.id == game_id).cloned() else {
            return;
        };
        match self.core.begin_session(game_id, now_unix()) {
            Ok(session) => match engine::spawn(ctx.clone(), game.path.clone()) {
                Ok(es) => {
                    self.host_ui = None;
                    self.detail = None;
                    self.reset_game_input();
                    // Phone games are landscape: lock the activity while the
                    // game is running (restored in `poll_running` on exit).
                    crate::set_game_orientation(true);
                    self.running = Some(RunningGame {
                        game_id,
                        session_id: session.id,
                        title: game.title.clone(),
                        session: es,
                        texture: None,
                        #[cfg(not(target_arch = "wasm32"))]
                        native_tex: None,
                        frame_size: (640, 480),
                        started_at: now_unix(),
                    });
                }
                Err(e) => {
                    let _ = self.core.end_session(session.id, Some(-1), now_unix());
                    self.toast(ToastKind::Error, e);
                }
            },
            Err(e) => self.toast(ToastKind::Error, e.to_string()),
        }
    }

    fn stop_game(&mut self) {
        if let Some(run) = &self.running {
            run.session.send(EngineCommand::Stop);
        }
    }

    fn scan_path(&mut self, path: &str, depth: u32) {
        let root = PathBuf::from(path.trim());
        if path.trim().is_empty() || !root.exists() {
            self.toast(ToastKind::Error, format!("路径不存在: {}", path.trim()));
            return;
        }
        match self.core.scan_directory(&root, depth.clamp(1, 6), now_unix()) {
            Ok(report) => {
                let added = report.added.len();
                if added > 0 {
                    let mut msg = format!("已添加 {} 个游戏", added);
                    if report.skipped > 0 {
                        msg.push_str(&format!("，跳过 {} 个已在库中的游戏", report.skipped));
                    }
                    if report.limit_hit {
                        msg.push_str("（达到目录上限，提前结束）");
                    }
                    self.toast(ToastKind::Success, msg);
                } else if report.skipped > 0 {
                    self.toast(
                        ToastKind::Info,
                        format!("发现 {} 个已在库中的游戏", report.skipped),
                    );
                } else {
                    self.toast(
                        ToastKind::Info,
                        format!("扫描了 {} 个目录，未发现可识别的游戏", report.scanned_dirs),
                    );
                }
                self.refresh();
            }
            Err(e) => self.toast(ToastKind::Error, e.to_string()),
        }
    }

    /// Poll the Android system file / folder picker launched from the add
    /// dialog or the detail panel's "更改启动文件…" button.
    #[cfg(target_os = "android")]
    fn poll_android_pick(&mut self) {
        if !crate::android_pick_pending() {
            return;
        }
        let dest = self.data_dir.join("picked");
        let purpose = self.android_pick;
        let allow_copy = !matches!(purpose, Some(AndroidPickPurpose::ScanFolder));
        match crate::poll_android_pick(&dest, allow_copy) {
            crate::AndroidPick::Pending => {}
            crate::AndroidPick::Canceled => self.android_pick = None,
            crate::AndroidPick::Failed => {
                self.android_pick = None;
                self.toast(ToastKind::Error, "读取所选路径失败");
            }
            crate::AndroidPick::Picked(path) => {
                match purpose.unwrap_or(AndroidPickPurpose::AddFile) {
                    AndroidPickPurpose::ChangeTarget(game_id) => {
                        self.android_pick = None;
                        match self.core.set_launch_target(game_id, &path) {
                            Ok(updated) => {
                                if let Some(d) = self.detail.as_mut() {
                                    if d.game_id == game_id {
                                        d.target_text = updated.path.clone();
                                        d.status = Some("启动文件已更新".to_string());
                                    }
                                }
                                self.refresh();
                                self.toast(ToastKind::Success, "启动文件已更新");
                            }
                            Err(e) => self.toast(ToastKind::Error, e.to_string()),
                        }
                    }
                    AndroidPickPurpose::ScanFolder => {
                        self.android_pick = None;
                        self.add_path = path.to_string_lossy().into_owned();
                    }
                    AndroidPickPurpose::AddFile => {
                        self.android_pick = None;
                        self.scan_path(&path.to_string_lossy(), 1);
                    }
                }
            }
        }
    }

    fn ensure_cover(&mut self, ctx: &egui::Context, game: &Game) -> Option<egui::TextureId> {
        if !self.covers.contains_key(&game.id) {
            let tex = game.cover_path.as_ref().and_then(|p| {
                let bytes = std::fs::read(p).ok()?;
                let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
                let (w, h) = img.dimensions();
                let ci = egui::ColorImage::from_rgba_unmultiplied(
                    [w as usize, h as usize],
                    img.as_raw(),
                );
                Some(ctx.load_texture(
                    format!("cover-{}", game.id),
                    ci,
                    TextureOptions::LINEAR,
                ))
            });
            self.covers.insert(game.id, tex);
        }
        self.covers.get(&game.id).and_then(|t| t.as_ref()).map(|t| t.id())
    }

    fn filtered_games(&self) -> Vec<Game> {
        let q = self.search.trim().to_lowercase();
        let mut list: Vec<Game> = self
            .games
            .iter()
            .filter(|g| {
                if q.is_empty() {
                    return true;
                }
                g.title.to_lowercase().contains(&q)
                    || g.tags.iter().any(|t| t.to_lowercase().contains(&q))
            })
            .cloned()
            .collect();
        match self.sort {
            SortKey::Recent => list.sort_by(|a, b| {
                b.last_played_at
                    .unwrap_or(-1)
                    .cmp(&a.last_played_at.unwrap_or(-1))
                    .then_with(|| a.title.cmp(&b.title))
            }),
            SortKey::Title => list.sort_by(|a, b| a.title.cmp(&b.title)),
            SortKey::Playtime => list.sort_by(|a, b| {
                b.total_play_seconds
                    .cmp(&a.total_play_seconds)
                    .then_with(|| a.title.cmp(&b.title))
            }),
            SortKey::Added => list.sort_by(|a, b| b.added_at.cmp(&a.added_at)),
        }
        list
    }

    // ---------- per-frame engine sync ----------

    fn poll_running(&mut self, ctx: &egui::Context) {
        let mut finished: Option<Result<(), String>> = None;
        if let Some(run) = &self.running {
            match run.session.exit_rx.try_recv() {
                Ok(res) => finished = Some(res),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => finished = Some(Err("引擎线程异常退出".into())),
            }
        }
        if let Some(res) = finished {
            if let Some(run) = self.running.take() {
                let now = now_unix();
                let duration = (now - run.started_at).max(0);
                match res {
                    Ok(()) => {
                        let _ = self.core.end_session(run.session_id, Some(0), now);
                        self.toast(
                            ToastKind::Success,
                            format!("《{}》已退出 · 本次游玩 {}", run.title, fmt_duration(duration)),
                        );
                    }
                    Err(e) => {
                        let _ = self.core.end_session(run.session_id, Some(1), now);
                        self.toast(ToastKind::Error, format!("《{}》运行失败: {}", run.title, e));
                    }
                }
                self.host_ui = None;
                self.reset_game_input();
                crate::set_game_orientation(false);
                self.refresh();
            }
            return;
        }
        // Sync the host-UI modal with the engine's pending request.
        if let Some(run) = &self.running {
            if let Some((id, req)) = run.session.bridge.pending_request() {
                if self.host_ui.as_ref().map(|d| d.id) != Some(id) {
                    self.host_ui = Some(hud::HostUiDialog::new(id, req));
                }
            }
        }
        if let (Some(run), Some(dlg)) = (&self.running, &mut self.host_ui) {
            if let Some(ans) = hud::show(ctx, dlg) {
                run.session.bridge.answer(ans);
                self.host_ui = None;
                self.block_input_frame = true;
            }
        }
    }
}

impl eframe::App for LauncherApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_running(&ctx);
        #[cfg(target_os = "android")]
        self.poll_android_pick();
        self.selftest_step(&ctx);
        if self.running.is_some() {
            #[cfg(not(target_arch = "wasm32"))]
            let rs = frame.wgpu_render_state();
            #[cfg(target_arch = "wasm32")]
            let rs: GameRenderState<'_> = {
                let _ = frame;
                None
            };
            self.draw_game(ui, rs);
        } else if self.ensure_file_access(&ctx) {
            self.draw_shell(ui);
        } else {
            self.draw_file_access_gate(ui, &ctx);
        }
        self.block_input_frame = false;
        crate::ime::end_frame(&ctx);
        self.draw_toasts(&ctx);
    }
}

// ---------- file access (Android) ----------

impl LauncherApp {
    /// Keep the Android shared-storage permission state fresh. Returns `true`
    /// when the launcher may scan/launch games (always true off Android or
    /// once granted).
    fn ensure_file_access(&mut self, ctx: &egui::Context) -> bool {
        if self.file_access {
            return true;
        }
        let due = self
            .file_access_checked
            .map_or(true, |t| t.elapsed() >= Duration::from_millis(400));
        if due {
            self.file_access_checked = Some(Instant::now());
            if crate::file_access_granted() {
                self.file_access = true;
                self.file_access_checked = None;
                self.refresh();
                self.toast(ToastKind::Success, "已获得文件访问权限");
                return true;
            }
        }
        // First launch without the permission: open the system grant screen
        // directly instead of making the user find the button.
        if !self.file_access_prompted {
            self.file_access_prompted = true;
            crate::request_file_access();
        }
        // Returning from the system settings screen must re-check promptly.
        ctx.request_repaint_after(Duration::from_millis(400));
        false
    }

    fn draw_file_access_gate(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::BG)
                    .inner_margin(Margin::symmetric(24, 24)),
            )
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space((ui.available_height() * 0.18).clamp(24.0, 220.0));
                    ui.label(
                        RichText::new("需要文件访问权限")
                            .size(22.0)
                            .strong()
                            .color(theme::TEXT),
                    );
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(
                            "Kirilume 需要读取共享存储中的游戏文件（如 /storage/emulated/0 下的 XP3 或解包目录），否则无法扫描和启动游戏。",
                        )
                        .size(13.0)
                        .color(theme::MUTED),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("在系统界面中允许「访问所有文件 / 存储」后返回，应用会自动继续。")
                            .size(13.0)
                            .color(theme::MUTED),
                    );
                    ui.add_space(16.0);
                    if ui.add(theme::primary_button("授予文件访问权限")).clicked() {
                        self.file_access_checked = None;
                        self.file_access_prompted = true;
                        crate::request_file_access();
                        ctx.request_repaint();
                    }
                    ui.add_space(6.0);
                    if ui.add(theme::ghost_button("已授权，重新检测")).clicked() {
                        self.file_access_checked = None;
                        self.file_access_prompted = true;
                        ctx.request_repaint();
                    }
                });
            });
    }
}

// ---------- shell (library / history / settings) ----------

impl LauncherApp {
    fn draw_shell(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mobile = ctx.viewport_rect().width() < 720.0;
        if mobile {
            egui::Panel::top("top-nav")
                .frame(
                    egui::Frame::new()
                        .fill(theme::PANEL)
                        .inner_margin(Margin::symmetric(12, 10)),
                )
                .show(ui, |ui| {
                    egui::Sides::new().show(
                        ui,
                        |ui| {
                            ui.label(
                                RichText::new("Kirilume")
                                    .size(18.0)
                                    .strong()
                                    .color(theme::ACCENT2),
                            );
                        },
                        |ui| {
                            for (v, label) in [
                                (View::Settings, "设置"),
                                (View::History, "历史"),
                                (View::Library, "游戏库"),
                            ] {
                                let selected = self.view == v;
                                let text = RichText::new(label).color(if selected {
                                    theme::TEXT
                                } else {
                                    theme::MUTED
                                });
                                if ui.selectable_label(selected, text).clicked() {
                                    self.view = v;
                                }
                            }
                        },
                    );
                });
        } else {
            egui::Panel::left("side-nav")
                .exact_size(200.0)
                .frame(
                    egui::Frame::new()
                        .fill(theme::PANEL)
                        .inner_margin(Margin::same(16)),
                )
                .show(ui, |ui| {
                    ui.add_space(4.0);
                    ui.label(RichText::new("Kirilume").size(24.0).strong().color(theme::ACCENT2));
                    ui.label(RichText::new("LAUNCHER").size(10.0).color(theme::DIM));
                    ui.add_space(18.0);
                    for (v, label) in [
                        (View::Library, "游戏库"),
                        (View::History, "最近游玩"),
                        (View::Settings, "设置"),
                    ] {
                        let selected = self.view == v;
                        let btn = egui::Button::new(
                            RichText::new(label)
                                .size(15.0)
                                .color(if selected { theme::TEXT } else { theme::MUTED }),
                        )
                        .fill(if selected {
                            Color32::from_rgba_unmultiplied(129, 140, 248, 40)
                        } else {
                            Color32::TRANSPARENT
                        })
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(9))
                        .min_size(Vec2::new(ui.available_width(), 36.0));
                        if ui.add(btn).clicked() {
                            self.view = v;
                        }
                    }
                    ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                        ui.label(
                            RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                                .size(11.0)
                                .color(theme::DIM),
                        );
                    });
                });
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::BG)
                    .inner_margin(Margin::symmetric(20, 16)),
            )
            .show(ui, |ui| match self.view {
                View::Library => self.draw_library(ui),
                View::History => self.draw_history(ui),
                View::Settings => self.draw_settings(ui),
            });
        self.draw_detail(&ctx);
        self.draw_add_dialog(&ctx);
    }

    fn draw_library(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let compact = ui.available_width() < 760.0;
        let mut controls = |ui: &mut egui::Ui| {
            if ui.add(theme::primary_button("＋ 添加游戏")).clicked() {
                self.show_add = true;
            }
            egui::ComboBox::from_id_salt("sort-by")
                .width(104.0)
                .selected_text(match self.sort {
                    SortKey::Recent => "最近游玩",
                    SortKey::Title => "按名称",
                    SortKey::Playtime => "按时长",
                    SortKey::Added => "按添加时间",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.sort, SortKey::Recent, "最近游玩");
                    ui.selectable_value(&mut self.sort, SortKey::Title, "按名称");
                    ui.selectable_value(&mut self.sort, SortKey::Playtime, "按时长");
                    ui.selectable_value(&mut self.sort, SortKey::Added, "按添加时间");
                });
            crate::ime::text_edit(ui, &mut self.search, |te| {
                te.hint_text("搜索标题 / 标签…").desired_width(170.0)
            });
        };
        if compact {
            ui.vertical(|ui| {
                ui.label(RichText::new("游戏库").size(22.0).strong());
                ui.label(RichText::new("管理已收录的 XP3 游戏，一键启动并自动记录时长").size(12.0).color(theme::DIM));
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| controls(ui));
            });
        } else {
            egui::Sides::new().show(
                ui,
                |ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("游戏库").size(22.0).strong());
                        ui.label(
                            RichText::new("管理已收录的 XP3 游戏，一键启动并自动记录时长")
                                .size(12.0)
                                .color(theme::DIM),
                        );
                    });
                },
                |ui| controls(ui),
            );
        }
        ui.add_space(10.0);

        let list = self.filtered_games();
        if list.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("还没有游戏").size(18.0).color(theme::MUTED));
                ui.label(
                    RichText::new("点击右上角「添加游戏」选择 .xp3 文件或扫描文件夹")
                        .color(theme::DIM),
                );
            });
            return;
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(12.0, 12.0);
                    for game in &list {
                        self.draw_game_card(&ctx, ui, game);
                    }
                });
            });
    }

    fn draw_game_card(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, game: &Game) {
        const CARD_W: f32 = 196.0;
        const COVER_H: f32 = 112.0;
        const CARD_H: f32 = 208.0;
        let running_this = self
            .running
            .as_ref()
            .map(|r| r.game_id == game.id)
            .unwrap_or(false);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(CARD_W, CARD_H), Sense::hover());
        let resp = ui.interact(rect, ui.scope_id().with(("card", game.id)), Sense::click());
        let hovered = resp.hovered();
        let painter = ui.painter().clone();
        painter.rect_filled(rect, CornerRadius::same(14), theme::CARD);
        painter.rect_stroke(
            rect,
            CornerRadius::same(14),
            Stroke::new(
                1.0,
                if running_this {
                    theme::ACCENT
                } else if hovered {
                    theme::BORDER_STRONG
                } else {
                    theme::BORDER
                },
            ),
            StrokeKind::Inside,
        );
        // Cover
        let cover_rect = Rect::from_min_size(rect.min + Vec2::new(1.0, 1.0), Vec2::new(CARD_W - 2.0, COVER_H));
        if let Some(tex) = self.ensure_cover(ctx, game) {
            painter.image(
                tex,
                cover_rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            let accent = theme::accent_for(game.id);
            let tint = Color32::from_rgb(
                (accent.r() as u16 / 4 + 18) as u8,
                (accent.g() as u16 / 4 + 18) as u8,
                (accent.b() as u16 / 4 + 30) as u8,
            );
            painter.rect_filled(
                cover_rect,
                CornerRadius {
                    nw: 13,
                    ne: 13,
                    sw: 0,
                    se: 0,
                },
                tint,
            );
            let ch = game
                .title
                .chars()
                .next()
                .map(|c| c.to_uppercase().collect::<String>())
                .unwrap_or_else(|| "?".to_string());
            painter.text(
                cover_rect.center(),
                Align2::CENTER_CENTER,
                ch,
                FontId::proportional(46.0),
                Color32::from_white_alpha(205),
            );
        }
        // Engine badge
        let badge = Rect::from_min_size(cover_rect.min + Vec2::new(8.0, 8.0), Vec2::new(44.0, 19.0));
        painter.rect_filled(
            badge,
            CornerRadius::same(6),
            Color32::from_rgba_unmultiplied(8, 10, 20, 200),
        );
        painter.text(
            badge.center(),
            Align2::CENTER_CENTER,
            game.effective_engine().to_uppercase(),
            FontId::proportional(10.0),
            theme::ACCENT2,
        );
        if running_this {
            let pill = Rect::from_min_size(
                cover_rect.right_top() + Vec2::new(-56.0, 8.0),
                Vec2::new(48.0, 19.0),
            );
            painter.rect_filled(
                pill,
                CornerRadius::same(6),
                Color32::from_rgba_unmultiplied(34, 211, 238, 46),
            );
            painter.text(
                pill.center(),
                Align2::CENTER_CENTER,
                "运行中",
                FontId::proportional(10.0),
                theme::ACCENT,
            );
        }
        // Texts
        let info = Rect::from_min_max(
            Pos2::new(rect.left() + 11.0, cover_rect.bottom() + 8.0),
            Pos2::new(rect.right() - 10.0, rect.bottom() - 8.0),
        );
        // Texts + play button live in a fixed-size child Ui so their layout
        // effects never disturb the parent `horizontal_wrapped` cursor (which
        // otherwise staggered the cards diagonally).
        let mut card_ui = ui.new_child(UiBuilder::new().max_rect(rect).layout(Layout::top_down(Align::Min)));
        card_ui.scope_builder(
            UiBuilder::new().max_rect(info).layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_width(info.width());
                ui.add(
                    egui::Label::new(RichText::new(&game.title).strong().size(14.0))
                        .truncate(),
                );
                let tag = game
                    .tags
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "暂无标签".to_string());
                let tag_color = if game.tags.is_empty() { theme::DIM } else { theme::ACCENT3 };
                ui.add(egui::Label::new(RichText::new(tag).size(11.5).color(tag_color)).truncate());
                ui.add_space(2.0);
                let played = if game.total_play_seconds > 0 {
                    format!("已玩 {}", fmt_duration(game.total_play_seconds))
                } else {
                    "未游玩".to_string()
                };
                let last = game
                    .last_played_at
                    .map(|t| format!("{}前", fmt_ago(now_unix() - t)))
                    .unwrap_or_else(|| "尚未游玩".to_string());
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("{} · {}", played, last))
                            .size(11.0)
                            .color(theme::MUTED),
                    )
                    .truncate(),
                );
            },
        );
        // Play / stop button (bottom-right corner of the cover)
        let btn_rect = Rect::from_center_size(
            Pos2::new(cover_rect.right() - 24.0, cover_rect.bottom() - 24.0),
            Vec2::splat(34.0),
        );
        let btn = egui::Button::new(
            RichText::new(if running_this { "■" } else { "▶" })
                .size(14.0)
                .color(Color32::from_rgb(8, 12, 24)),
        )
        .fill(if running_this { theme::DANGER } else { theme::ACCENT })
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(17));
        let btn_resp = card_ui.put(btn_rect, btn);
        if btn_resp.clicked() {
            if running_this {
                self.stop_game();
            } else {
                self.start_game(ctx, game.id);
            }
            return;
        }
        if resp.clicked() {
            self.detail = Some(DetailState {
                game_id: game.id,
                title: game.title.clone(),
                tags_text: game.tags.join(", "),
                target_text: game.path.clone(),
                engine_override: game.engine_override.clone().unwrap_or_default(),
                confirm_remove: false,
                status: None,
            });
        }
    }

    fn draw_detail(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.detail.take() else {
            return;
        };
        let Some(game) = self.games.iter().find(|g| g.id == d.game_id).cloned() else {
            return;
        };
        let viewport = ctx.viewport_rect();
        let mut open = true;
        let mut action: Option<&'static str> = None;
        egui::Window::new("游戏详情")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ctx, |ui| {
                let w = (viewport.width() - 56.0).clamp(220.0, 430.0);
                ui.set_width(w);
                let footer_h = 46.0;
                let max_h = (viewport.height() - 140.0).clamp(120.0, 620.0);
                let scroll_h = (max_h - footer_h).max(48.0);
                egui::ScrollArea::vertical()
                    .max_height(scroll_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            // Cover thumb
                            let (thumb, _) =
                                ui.allocate_exact_size(Vec2::new(132.0, 78.0), Sense::hover());
                            let p = ui.painter_at(thumb);
                            if let Some(tex) = self.ensure_cover(ctx, &game) {
                                p.image(
                                    tex,
                                    thumb,
                                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                            } else {
                                p.rect_filled(thumb, CornerRadius::same(8), theme::CARD);
                                p.text(
                                    thumb.center(),
                                    Align2::CENTER_CENTER,
                                    "无封面",
                                    FontId::proportional(13.0),
                                    theme::DIM,
                                );
                            }
                            #[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
                            {
                                ui.vertical(|ui| {
                                    if ui.add(theme::ghost_button("选择封面…")).clicked() {
                                        action = Some("pick_cover");
                                    }
                                    if game.cover_path.is_some()
                                        && ui.add(theme::ghost_button("清除封面")).clicked()
                                    {
                                        action = Some("clear_cover");
                                    }
                                });
                            }
                        });
                        ui.add_space(4.0);
                        ui.label(RichText::new("标题").size(12.0).color(theme::MUTED));
                        crate::ime::text_edit(ui, &mut d.title, |te| {
                            te.desired_width(f32::INFINITY)
                        });
                        ui.label(RichText::new("标签（逗号分隔）").size(12.0).color(theme::MUTED));
                        crate::ime::text_edit(ui, &mut d.tags_text, |te| {
                            te.desired_width(f32::INFINITY)
                        });
                        ui.label(RichText::new("启动文件").size(12.0).color(theme::MUTED));
                        ui.add(
                            egui::Label::new(
                                RichText::new(&d.target_text)
                                    .size(12.0)
                                    .color(theme::MUTED)
                                    .monospace(),
                            )
                            .wrap(),
                        );
                        #[cfg(not(any(target_os = "ios", target_arch = "wasm32")))]
                        if ui.add(theme::ghost_button("更改启动文件…")).clicked() {
                            action = Some("change_target");
                        }
                        ui.label(RichText::new("引擎").size(12.0).color(theme::MUTED));
                        egui::ComboBox::from_id_salt("engine-override")
                            .selected_text(if d.engine_override.is_empty() {
                                "默认（内置 krkr-core）".to_string()
                            } else {
                                d.engine_override.clone()
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut d.engine_override,
                                    String::new(),
                                    "默认（内置 krkr-core）",
                                );
                                for e in self.core.engines() {
                                    ui.selectable_value(
                                        &mut d.engine_override,
                                        e.id.clone(),
                                        e.name,
                                    );
                                }
                            });
                        if let Some(status) = &d.status {
                            ui.label(RichText::new(status).size(12.0).color(theme::WARN));
                        }
                    });
                    ui.add_space(6.0);
                    let (left_action, right_action) = egui::Sides::new().show(
                        ui,
                        |ui| {
                            let mut a: Option<&'static str> = None;
                            if ui.add(theme::primary_button("保存更改")).clicked() {
                                a = Some("save");
                            }
                            if ui.add(theme::ghost_button("关闭")).clicked() {
                                a = Some("close");
                            }
                            a
                        },
                        |ui| {
                            let mut a: Option<&'static str> = None;
                            let remove_label = if d.confirm_remove {
                                "确认移除？"
                            } else {
                                "移除游戏"
                            };
                            if ui.add(theme::danger_button(remove_label)).clicked() {
                                if d.confirm_remove {
                                    a = Some("remove");
                                } else {
                                    d.confirm_remove = true;
                                }
                            }
                            a
                        },
                    );
                    // Footer buttons only fill in when no in-dialog button
                    // (cover / launch target) already requested an action.
                    if let Some(a) = left_action.or(right_action) {
                        action = Some(a);
                    }

            });

        // Apply actions outside the closure (self is fully available here).
        match action {
            Some("save") => {
                let title = d.title.trim().to_string();
                let tags: Vec<String> = d
                    .tags_text
                    .split([',', '，'])
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty())
                    .collect();
                match self.core.update_game(
                    d.game_id,
                    Some(title),
                    Some(tags),
                    Some(d.engine_override.clone()),
                ) {
                    Ok(updated) => {
                        d.title = updated.title.clone();
                        d.tags_text = updated.tags.join(", ");
                        d.status = Some("已保存".to_string());
                        self.refresh();
                    }
                    Err(e) => d.status = Some(format!("保存失败: {}", e)),
                }
            }
            Some("pick_cover") => {
                #[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
                {
                    if let Some(file) = rfd::FileDialog::new()
                        .add_filter("图片", &["png", "jpg", "jpeg", "webp", "bmp", "gif"])
                        .pick_file()
                    {
                        match self.core.set_cover(d.game_id, &file) {
                            Ok(_) => {
                                self.covers.remove(&d.game_id);
                                self.refresh();
                                d.status = Some("封面已更新".to_string());
                            }
                            Err(e) => d.status = Some(format!("设置封面失败: {}", e)),
                        }
                    }
                }
            }
            Some("clear_cover") => match self.core.clear_cover(d.game_id) {
                Ok(_) => {
                    self.covers.remove(&d.game_id);
                    self.refresh();
                    d.status = Some("封面已清除".to_string());
                }
                Err(e) => d.status = Some(format!("清除封面失败: {}", e)),
            },
            #[cfg(not(any(target_os = "ios", target_arch = "wasm32")))]
            Some("change_target") => {
                #[cfg(target_os = "android")]
                {
                    // Open the picker in the folder of the currently selected
                    // launch file so the user can pick a sibling archive.
                    let initial = start_dir_of(&d.target_text);
                    self.android_pick = Some(AndroidPickPurpose::ChangeTarget(d.game_id));
                    if crate::android_pick_file(&initial) {
                        d.status = Some("请在系统文件选择器中选择 .xp3 主包…".to_string());
                    } else {
                        self.android_pick = None;
                        d.status = Some("无法打开系统文件选择器".to_string());
                    }
                }
                #[cfg(not(target_os = "android"))]
                {
                    let mut dlg = rfd::FileDialog::new().add_filter("XP3 归档", &["xp3"]);
                    let dir = PathBuf::from(start_dir_of(&d.target_text));
                    if dir.is_dir() {
                        dlg = dlg.set_directory(dir);
                    }
                    if let Some(file) = dlg.pick_file() {
                        match self.core.set_launch_target(d.game_id, &file) {
                            Ok(updated) => {
                                d.target_text = updated.path.clone();
                                d.status = Some("启动文件已更新".to_string());
                                self.refresh();
                            }
                            Err(e) => d.status = Some(format!("{}", e)),
                        }
                    }
                }
            }
            Some("remove") => {
                if self.running.as_ref().map(|r| r.game_id) == Some(d.game_id) {
                    d.status = Some("游戏正在运行，请先停止后再移除".to_string());
                } else {
                    match self.core.remove_game(d.game_id) {
                        Ok(_) => {
                            self.covers.remove(&d.game_id);
                            self.refresh();
                            self.toast(ToastKind::Success, "已从库中移除");
                            d.confirm_remove = false;
                            self.detail = None;
                            return;
                        }
                        Err(e) => d.status = Some(format!("移除失败: {}", e)),
                    }
                }
            }
            Some("close") => {
                self.detail = None;
                return;
            }
            _ => {}
        }
        if !open {
            self.detail = None;
            return;
        }
        self.detail = Some(d);
    }

    fn draw_add_dialog(&mut self, ctx: &egui::Context) {
        if !self.show_add {
            return;
        }
        let viewport = ctx.viewport_rect();
        let mut open = true;
        let mut action: Option<&'static str> = None;
        egui::Window::new("添加游戏")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ctx, |ui| {
                let w = (viewport.width() - 56.0).clamp(220.0, 420.0);
                ui.set_width(w);
                let footer_h = 40.0;
                let max_h = (viewport.height() - 140.0).clamp(120.0, 560.0);
                let scroll_h = (max_h - footer_h).max(48.0);
                egui::ScrollArea::vertical()
                    .max_height(scroll_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        #[cfg(not(any(target_os = "ios", target_arch = "wasm32")))]
                        {
                            ui.label(RichText::new("选择游戏文件").size(12.0).color(theme::MUTED));
                            if ui.add(theme::primary_button("选择游戏文件 (.xp3)")).clicked() {
                                action = Some("pick_file");
                            }
                            ui.add_space(6.0);
                        }
                        ui.label(
                            RichText::new("扫描指定路径（文件或目录）")
                                .size(12.0)
                                .color(theme::MUTED),
                        );
                        let hint = if cfg!(target_os = "ios") {
                            default_scan_path()
                        } else {
                            "/storage/emulated/0/Games".to_string()
                        };
                        #[cfg(not(any(target_os = "ios", target_arch = "wasm32")))]
                        ui.horizontal(|ui| {
                            let w = (ui.available_width() - 74.0).max(100.0);
                            crate::ime::text_edit(ui, &mut self.add_path, |te| {
                                te.desired_width(w).hint_text(hint.as_str())
                            });
                            if ui.add(theme::ghost_button("浏览…")).clicked() {
                                action = Some("browse_path");
                            }
                        });
                        #[cfg(any(target_os = "ios", target_arch = "wasm32"))]
                        crate::ime::text_edit(ui, &mut self.add_path, |te| {
                            te.desired_width(f32::INFINITY).hint_text(hint.as_str())
                        });
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("深度").size(12.0).color(theme::MUTED));
                            ui.add(
                                egui::DragValue::new(&mut self.add_depth)
                                    .range(1..=6)
                                    .speed(0.1),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.add(theme::primary_button("扫描")).clicked() {
                                    action = Some("scan_path");
                                }
                            });
                        });
                        if cfg!(target_os = "android") {
                            ui.horizontal_wrapped(|ui| {
                                for p in [
                                    "/storage/emulated/0/Games",
                                    "/storage/emulated/0/Download",
                                    "/storage/emulated/0/0mygal/krkr",
                                    "/storage/emulated/0",
                                ] {
                                    if ui.selectable_label(self.add_path == p, p).clicked() {
                                        self.add_path = p.to_string();
                                    }
                                }
                            });
                        } else if cfg!(target_os = "ios") {
                            // Games copied into the app's Documents folder via
                            // the Files app / Finder (Info.plist file sharing).
                            let docs = default_scan_path();
                            if !docs.is_empty() {
                                ui.horizontal_wrapped(|ui| {
                                    if ui
                                        .selectable_label(self.add_path == docs, docs.as_str())
                                        .clicked()
                                    {
                                        self.add_path = docs.clone();
                                    }
                                });
                            }
                        }                    });
                    ui.add_space(4.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(theme::ghost_button("关闭")).clicked() {
                            action = Some("close");
                        }
                    });
            });
        match action {
            #[cfg(not(any(target_os = "ios", target_arch = "wasm32")))]
            Some("pick_file") => {
                #[cfg(target_os = "android")]
                {
                    self.android_pick = Some(AndroidPickPurpose::AddFile);
                    let init = self.add_path.trim().to_string();
                    if crate::android_pick_file(&init) {
                        self.show_add = false;
                        return;
                    }
                    self.android_pick = None;
                    self.toast(ToastKind::Error, "无法打开系统文件选择器");
                }
                #[cfg(not(target_os = "android"))]
                {
                    let mut dlg = rfd::FileDialog::new().add_filter("XP3 归档", &["xp3"]);
                    let dir = PathBuf::from(start_dir_of(&self.add_path));
                    if dir.is_dir() {
                        dlg = dlg.set_directory(dir);
                    }
                    if let Some(file) = dlg.pick_file() {
                        self.scan_path(&file.to_string_lossy(), 1);
                        self.show_add = false;
                        return;
                    }
                }
            }
            #[cfg(not(any(target_os = "ios", target_arch = "wasm32")))]
            Some("browse_path") => {
                #[cfg(target_os = "android")]
                {
                    self.android_pick = Some(AndroidPickPurpose::ScanFolder);
                    let init = self.add_path.trim().to_string();
                    if !crate::android_pick_folder(&init) {
                        self.android_pick = None;
                        self.toast(ToastKind::Error, "无法打开系统文件夹选择器");
                    }
                }
                #[cfg(not(target_os = "android"))]
                {
                    let mut dlg = rfd::FileDialog::new();
                    let cur = self.add_path.trim();
                    if !cur.is_empty() && PathBuf::from(cur).is_dir() {
                        dlg = dlg.set_directory(cur);
                    }
                    if let Some(dir) = dlg.pick_folder() {
                        self.add_path = dir.to_string_lossy().into_owned();
                    }
                }
            }
            Some("scan_path") => {
                let path = self.add_path.clone();
                let depth = self.add_depth;
                self.scan_path(&path, depth);
            }
            Some("close") => {
                self.show_add = false;
                return;
            }
            _ => {}
        }
        if !open {
            self.show_add = false;
        }
    }

    fn draw_history(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("最近游玩").size(22.0).strong());
        ui.label(RichText::new("游玩历史与时长统计").size(12.0).color(theme::DIM));
        ui.add_space(10.0);
        // Stats strip: 2 columns on phones, wrapping cards on wide screens.
        let stats: [(&str, String); 4] = [
            ("累计游玩", fmt_duration(self.stats.total_play_seconds)),
            ("启动次数", format!("{} 次", self.stats.total_sessions)),
            ("近 7 天", fmt_duration(self.stats.last_7d_seconds)),
            ("游戏数", format!("{} 个", self.stats.total_games)),
        ];
        let compact = ui.available_width() < 560.0;
        if compact {
            let gap = 8.0;
            let card_w = ((ui.available_width() - gap) / 2.0).max(80.0);
            for pair in stats.chunks(2) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(gap, gap);
                    for (label, value) in pair {
                        stat_card_width(ui, label, value, card_w);
                    }
                });
                ui.add_space(gap);
            }
        } else {
            ui.horizontal_wrapped(|ui| {
                for (label, value) in &stats {
                    stat_card(ui, label, value);
                }
            });
        }
        ui.add_space(8.0);
        if self.history.is_empty() {
            ui.label(RichText::new("还没有游玩记录").color(theme::MUTED));
            return;
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for entry in &self.history {
                    let (status, color) = match entry.exit_code {
                        Some(0) => ("已完成".to_string(), theme::SUCCESS),
                        Some(code) => (format!("异常 (code {})", code), theme::DANGER),
                        None => ("已中断".to_string(), theme::WARN),
                    };
                    egui::Frame::new()
                        .fill(theme::CARD)
                        .stroke(Stroke::new(1.0, theme::BORDER))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.vertical(|ui| {
                                ui.set_width(ui.available_width());
                                ui.add(
                                    egui::Label::new(RichText::new(&entry.title).strong())
                                        .truncate(),
                                );
                                egui::Sides::new().show(
                                    ui,
                                    |ui| {
                                        ui.label(
                                            RichText::new(fmt_datetime(entry.started_at))
                                                .size(12.0)
                                                .color(theme::DIM),
                                        );
                                    },
                                    |ui| {
                                        ui.label(
                                            RichText::new(fmt_duration(
                                                entry.duration_seconds.unwrap_or(0),
                                            ))
                                            .size(12.5)
                                            .color(theme::MUTED),
                                        );
                                        ui.label(RichText::new(status).size(12.0).color(color));
                                    },
                                );
                            });
                        });
                    ui.add_space(4.0);
                }
            });
    }

    fn draw_settings(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("设置").size(22.0).strong());
        ui.label(RichText::new("引擎、扫描目录与本地数据").size(12.0).color(theme::DIM));
        ui.add_space(10.0);
        let compact = ui.available_width() < 430.0;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                section(ui, "引擎", |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "默认使用随启动器内置的 krkr-core 引擎（egui + winit 单进程内嵌），无需外部可执行文件。",
                            )
                            .color(theme::MUTED),
                        )
                        .wrap(),
                    );
                    let mut save_bin = false;
                    if compact {
                        crate::ime::text_edit(ui, &mut self.settings_krkr_bin, |te| {
                            te.hint_text("外部引擎可执行文件（可选）")
                                .desired_width(f32::INFINITY)
                        });
                        save_bin = ui.add(theme::primary_button("保存")).clicked();
                    } else {
                        ui.horizontal(|ui| {
                            let w = (ui.available_width() - 78.0).max(140.0);
                            crate::ime::text_edit(ui, &mut self.settings_krkr_bin, |te| {
                                te.hint_text("外部引擎可执行文件（可选）")
                                    .desired_width(w)
                            });
                            save_bin = ui.add(theme::primary_button("保存")).clicked();
                        });
                    }
                    if save_bin {
                        let bin = self.settings_krkr_bin.trim().to_string();
                        match self.core.update_settings(Some(bin), None) {
                            Ok(_) => {
                                self.refresh();
                                self.toast(ToastKind::Success, "引擎设置已保存");
                            }
                            Err(e) => self.toast(ToastKind::Error, e.to_string()),
                        }
                    }
                    ui.add(
                        egui::Label::new(
                            RichText::new("当前生效：内置 krkr-core（随启动器打包）")
                                .size(12.0)
                                .color(theme::DIM),
                        )
                        .wrap(),
                    );
                });
                ui.add_space(8.0);
                section(ui, "扫描目录", |ui| {
                    let dirs: Vec<ScanDir> = self.settings.scan_dirs.clone();
                    if dirs.is_empty() {
                        ui.label(RichText::new("还没有保存的扫描目录").color(theme::DIM));
                    }
                    let mut remove: Option<usize> = None;
                    let mut scan: Option<(String, u32)> = None;
                    for (i, dir) in dirs.iter().enumerate() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&dir.path)
                                    .monospace()
                                    .size(12.0)
                                    .color(theme::MUTED),
                            )
                            .wrap(),
                        );
                        ui.horizontal_wrapped(|ui| {
                            if ui.add(theme::ghost_button("扫描")).clicked() {
                                scan = Some((dir.path.clone(), dir.depth));
                            }
                            if ui.add(theme::ghost_button("移除")).clicked() {
                                remove = Some(i);
                            }
                            ui.label(
                                RichText::new(format!("深度 {}", dir.depth))
                                    .size(11.0)
                                    .color(theme::DIM),
                            );
                        });
                        ui.add_space(4.0);
                    }
                    if let Some((p, depth)) = scan {
                        self.add_path = p.clone();
                        self.add_depth = depth;
                        self.scan_path(&p, depth);
                    }
                    if let Some(i) = remove {
                        let mut next = dirs.clone();
                        next.remove(i);
                        match self.core.update_settings(None, Some(next)) {
                            Ok(_) => self.refresh(),
                            Err(e) => self.toast(ToastKind::Error, e.to_string()),
                        }
                    }
                    #[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
                    if ui.add(theme::ghost_button("添加目录…")).clicked() {
                        if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                            let mut next = dirs.clone();
                            next.push(ScanDir {
                                path: dir.to_string_lossy().into_owned(),
                                depth: 2,
                            });
                            match self.core.update_settings(None, Some(next)) {
                                Ok(_) => self.refresh(),
                                Err(e) => self.toast(ToastKind::Error, e.to_string()),
                            }
                        }
                    }
                });
                ui.add_space(8.0);
                if cfg!(any(target_os = "android", target_os = "ios")) {
                    section(ui, "手机虚拟控件", |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(
                                    "游戏内右上角悬浮工具条可随时隐藏；隐藏后仍可在本页重新开启或直接开关虚拟鼠标 / 虚拟键盘。",
                                )
                                .color(theme::MUTED),
                            )
                            .wrap(),
                        );
                        let mut changed = false;
                        changed |= ui
                            .checkbox(&mut self.vprefs.show_toolbar, "游戏内显示悬浮工具条")
                            .changed();
                        changed |= ui
                            .checkbox(&mut self.vprefs.mouse_on, "启用虚拟鼠标")
                            .changed();
                        changed |= ui
                            .checkbox(&mut self.vprefs.keyboard_on, "启用虚拟键盘")
                            .changed();
                        changed |= ui
                            .checkbox(&mut self.vprefs.show_hint, "显示鼠标操作提示")
                            .changed();
                        if ui.add(theme::ghost_button("重置虚拟控件设置")).clicked() {
                            self.vprefs = VInputPrefs::default();
                            changed = true;
                        }
                        if changed {
                            self.vprefs.save(&self.data_dir);
                            self.toast(ToastKind::Success, "虚拟控件设置已保存");
                        }
                    });
                }
                ui.add_space(8.0);
                section(ui, "本地数据", |ui| {
                    for (label, value) in [
                        ("数据目录", self.data_dir.to_string_lossy().into_owned()),
                        (
                            "数据文件",
                            self.core.store_path().to_string_lossy().into_owned(),
                        ),
                        (
                            "封面色目录",
                            self.core.covers_dir().to_string_lossy().into_owned(),
                        ),
                    ] {
                        ui.label(RichText::new(label).size(12.0).color(theme::MUTED));
                        ui.add(
                            egui::Label::new(
                                RichText::new(value).monospace().size(11.5).color(theme::DIM),
                            )
                            .wrap(),
                        );
                        ui.add_space(2.0);
                    }
                });
            });
    }

    // ---------- game view + input forwarding ----------

    fn reset_game_input(&mut self) {
        self.touch_mouse.reset();
        self.vkeys.reset();
        self.touch_claims.clear();
        self.touch_gesture = TouchGesture::new();
        self.session_clock = Instant::now();
        self.vpanel = VPanelState::default();
    }

    /// Drop every in-progress input (mouse drag, held keys, active touches)
    /// and send the matching release commands to the engine.
    fn release_game_input(&mut self, draw_rect: Rect, canvas: (u32, u32)) {
        let mut cmds: Vec<EngineCommand> = Vec::new();
        let mut actions: Vec<GestureAction> = Vec::new();
        self.touch_mouse.release_all(&mut actions);
        cmds.extend(gesture_commands(&actions, draw_rect, canvas));
        self.vkeys.release_all(&mut cmds);
        self.touch_gesture.reset(&mut cmds);
        self.touch_claims.clear();
        if let Some(run) = &self.running {
            for cmd in cmds {
                run.session.send(cmd);
            }
        }
    }

    fn draw_game(&mut self, root: &mut egui::Ui, rs: GameRenderState<'_>) {
        #[cfg(target_arch = "wasm32")]
        let _ = rs;
        let ctx = root.ctx().clone();
        // iOS uses the same touch-first (virtual controls + gestures) path.
        let mobile = cfg!(any(target_os = "android", target_os = "ios"));
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(Color32::BLACK).inner_margin(Margin::ZERO))
            .show(root, |ui| {
                let rect = ui.max_rect();
                // Take a fresh canvas frame from the worker (if any).
                if let Some(run) = self.running.as_mut() {
                    if let Some((w, h, pixels)) = run.session.bridge.take_frame() {
                        #[cfg(not(target_arch = "wasm32"))]
                        let mut uploaded = false;
                        #[cfg(target_arch = "wasm32")]
                        let uploaded = false;
                        #[cfg(not(target_arch = "wasm32"))]
                        if let Some(rs) = rs {
                            use eframe::wgpu;
                            let dev = &rs.device;
                            let need_new = match &run.native_tex {
                                Some((tw, th, _, _)) => *tw != w || *th != h,
                                None => true,
                            };
                            if need_new {
                                if let Some((_, _, _, old_id)) = run.native_tex.take() {
                                    rs.renderer.write().free_texture(&old_id);
                                }
                                let tex = dev.create_texture(&wgpu::TextureDescriptor {
                                    label: Some("kirilume-canvas"),
                                    size: wgpu::Extent3d {
                                        width: w,
                                        height: h,
                                        depth_or_array_layers: 1,
                                    },
                                    mip_level_count: 1,
                                    sample_count: 1,
                                    dimension: wgpu::TextureDimension::D2,
                                    format: wgpu::TextureFormat::Rgba8Unorm,
                                    usage: wgpu::TextureUsages::TEXTURE_BINDING
                                        | wgpu::TextureUsages::COPY_DST,
                                    view_formats: &[],
                                });
                                let view =
                                    tex.create_view(&wgpu::TextureViewDescriptor::default());
                                let id = rs.renderer.write().register_native_texture(
                                    dev,
                                    &view,
                                    wgpu::FilterMode::Linear,
                                );
                                run.native_tex = Some((w, h, tex, id));
                            }
                            if let Some((_, _, tex, _)) = &run.native_tex {
                                rs.queue.write_texture(
                                    wgpu::TexelCopyTextureInfo {
                                        texture: tex,
                                        mip_level: 0,
                                        origin: wgpu::Origin3d::ZERO,
                                        aspect: wgpu::TextureAspect::All,
                                    },
                                    &pixels,
                                    wgpu::TexelCopyBufferLayout {
                                        offset: 0,
                                        bytes_per_row: Some(w * 4),
                                        rows_per_image: Some(h),
                                    },
                                    wgpu::Extent3d {
                                        width: w,
                                        height: h,
                                        depth_or_array_layers: 1,
                                    },
                                );
                                uploaded = true;
                            }
                        }
                        if !uploaded {
                            // Fallback: engine frames are always opaque (alpha
                            // 255), so the premultiplied constructor is a
                            // straight byte copy.
                            let img = egui::ColorImage::from_rgba_premultiplied(
                                [w as usize, h as usize],
                                &pixels,
                            );
                            match &mut run.texture {
                                Some(tex) => tex.set(img, TextureOptions::LINEAR),
                                None => {
                                    run.texture = Some(ctx.load_texture(
                                        "game-canvas",
                                        img,
                                        TextureOptions::LINEAR,
                                    ))
                                }
                            }
                        }
                        krkr_core::render::wgpu_ctx::recycle_frame_buffer(pixels);
                        run.frame_size = (w, h);
                    }
                }
                let (tex_id, canvas) = match self.running.as_ref() {
                    Some(r) => (r.texture_id(), r.frame_size),
                    None => return,
                };
                let (cw, ch) = (canvas.0.max(1) as f32, canvas.1.max(1) as f32);
                let scale = (rect.width() / cw).min(rect.height() / ch).max(0.0001);
                let draw_rect = Rect::from_center_size(rect.center(), Vec2::new(cw * scale, ch * scale));
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 0.0, Color32::BLACK);
                if let Some(id) = tex_id {
                    painter.image(
                        id,
                        draw_rect,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }

                let blocked = self.host_ui.is_some() || self.block_input_frame;
                let mut ui_rects: Vec<Rect> = Vec::new();

                if mobile && !blocked {
                    // Raw-touch driven overlays: virtual keyboard first, then
                    // the virtual mouse cursor above it (NimbusVN view order).
                    let show_kb = self.vprefs.keyboard_on
                        && !self.vpanel.settings_open
                        && self.vpanel.picking.is_none();
                    if show_kb {
                        if self.vpanel.edit_mode {
                            painter.text(
                                Pos2::new(rect.center().x, 10.0),
                                Align2::CENTER_TOP,
                                "点选按键后拖动位置；底部滑杆调大小 / 删除",
                                FontId::proportional(12.0),
                                Color32::from_rgba_unmultiplied(255, 255, 255, 0xCC),
                            );
                        }
                        vinput::paint_keyboard(
                            &painter,
                            rect,
                            &self.vprefs,
                            &self.vkeys,
                            self.vpanel.edit_mode,
                        );
                    }
                    let show_mouse = self.vprefs.mouse_on
                        && !self.vpanel.edit_mode
                        && !self.vpanel.settings_open
                        && self.vpanel.picking.is_none();
                    if show_mouse {
                        self.touch_mouse.set_bounds(draw_rect);
                        self.touch_mouse.set_hint_enabled(
                            self.vprefs.show_hint
                                && !(self.vprefs.show_toolbar && self.vprefs.collapsed),
                        );
                        self.touch_mouse.set_cursor_scale(self.vprefs.mouse_scale);
                        let now = Instant::now();
                        if self.touch_mouse.paint(&painter, draw_rect, now) {
                            ctx.request_repaint_after(Duration::from_millis(30));
                        }
                    } else {
                        self.touch_mouse.set_hint_enabled(false);
                    }
                }

                // egui overlay UI (toolbar / settings / key picker / layout bar / IME).
                if mobile && !blocked {
                    let mut outcome = VUiOutcome::default();
                    let mut cmds: Vec<EngineCommand> = Vec::new();
                    if self.vprefs.show_toolbar {
                        let tb = vpanel::show_toolbar(
                            &ctx,
                            &mut self.vprefs,
                            &mut self.vpanel,
                            &mut self.vkeys,
                            &mut cmds,
                            &mut outcome,
                        );
                        if !self.vpanel.settings_open && self.vpanel.picking.is_none() {
                            ui_rects.push(tb);
                        }
                    }
                    vpanel::show_settings(
                        &ctx,
                        rect,
                        &mut self.vprefs,
                        &mut self.vpanel,
                        &mut self.vkeys,
                        &mut cmds,
                        &mut outcome,
                    );
                    vpanel::show_key_picker(
                        &ctx,
                        rect,
                        &mut self.vprefs,
                        &mut self.vpanel,
                        &mut self.vkeys,
                        &mut cmds,
                        &mut outcome,
                    );
                    let bar = vpanel::show_layout_bar(
                        &ctx,
                        &mut self.vprefs,
                        &mut self.vpanel,
                        &mut self.vkeys,
                        &mut cmds,
                        &mut outcome,
                    );
                    if self.vpanel.edit_mode {
                        ui_rects.push(bar);
                    }
                    let ime_bar = vpanel::show_ime_bar(&ctx, &mut self.vpanel);
                    if self.vpanel.ime_active {
                        ui_rects.push(ime_bar);
                    }
                    if outcome.save {
                        self.vprefs.save(&self.data_dir);
                    }
                    if outcome.release_mouse {
                        let mut actions = Vec::new();
                        self.touch_mouse.release_all(&mut actions);
                        cmds.extend(gesture_commands(&actions, draw_rect, canvas));
                    }
                    // Typed text from the IME bar -> game KeyPress.
                    if self.vpanel.ime_active {
                        let chars: Vec<char> = self.vpanel.ime_text.chars().collect();
                        if self.vpanel.ime_sent > chars.len() {
                            self.vpanel.ime_sent = chars.len();
                        }
                        while self.vpanel.ime_sent < chars.len() {
                            let code = chars[self.vpanel.ime_sent] as u32 as i64;
                            if code >= 32 {
                                cmds.push(EngineCommand::KeyPress(code));
                            }
                            self.vpanel.ime_sent += 1;
                        }
                    }
                    if let Some(run) = &self.running {
                        for cmd in cmds {
                            run.session.send(cmd);
                        }
                    }
                }

                if blocked
                    || (mobile && (self.vpanel.settings_open || self.vpanel.picking.is_some()))
                {
                    if mobile {
                        self.release_game_input(draw_rect, canvas);
                    }
                } else if mobile {
                    self.android_game_input(&ctx, rect, draw_rect, canvas, &ui_rects);
                } else {
                    self.desktop_game_input(&ctx, draw_rect, canvas);
                }
            });
    }

    fn desktop_game_input(&mut self, ctx: &egui::Context, draw_rect: Rect, canvas: (u32, u32)) {
        let mut cmds: Vec<EngineCommand> = Vec::new();
        let map = canvas_mapper(draw_rect, canvas);
        ctx.input(|i| {
            let m = i.modifiers;
            cmds.push(EngineCommand::Modifiers {
                shift: m.shift,
                ctrl: m.ctrl,
                alt: m.alt,
            });
            cmds.push(EngineCommand::Focus(i.focused));
            for ev in &i.events {
                match ev {
                    egui::Event::PointerMoved(pos) => {
                        let (x, y) = map(*pos);
                        cmds.push(EngineCommand::PointerMove(x, y));
                    }
                    egui::Event::PointerButton {
                        pos,
                        button,
                        pressed,
                        ..
                    } => {
                        let mb = match button {
                            egui::PointerButton::Primary => 0,
                            egui::PointerButton::Secondary => 1,
                            egui::PointerButton::Middle => 2,
                            _ => continue,
                        };
                        let (x, y) = map(*pos);
                        cmds.push(EngineCommand::PointerMove(x, y));
                        cmds.push(EngineCommand::PointerButton(mb, *pressed, true));
                    }
                    egui::Event::MouseWheel { delta, .. } => {
                        let d = if delta.y > 0.0 {
                            -120
                        } else if delta.y < 0.0 {
                            120
                        } else {
                            0
                        };
                        if d != 0 {
                            cmds.push(EngineCommand::Wheel(d));
                        }
                    }
                    egui::Event::Key {
                        key,
                        pressed,
                        repeat,
                        ..
                    } => {
                        if *key == egui::Key::BrowserBack {
                            if *pressed {
                                cmds.push(EngineCommand::Stop);
                            }
                            continue;
                        }
                        if let Some(code) = engine::map_key(*key) {
                            if *pressed {
                                cmds.push(EngineCommand::KeyDown(code, *repeat));
                            } else {
                                cmds.push(EngineCommand::KeyUp(code));
                            }
                        }
                    }
                    egui::Event::Text(text) => {
                        for ch in text.chars() {
                            if !ch.is_control() {
                                cmds.push(EngineCommand::KeyPress(ch as i64));
                            }
                        }
                    }
                    _ => {}
                }
            }
        });
        if let Some(run) = self.running.as_ref() {
            for cmd in cmds {
                run.session.send(cmd);
            }
        }
    }

    fn android_game_input(
        &mut self,
        ctx: &egui::Context,
        view_rect: Rect,
        draw_rect: Rect,
        canvas: (u32, u32),
        ui_rects: &[Rect],
    ) {
        let map = canvas_mapper(draw_rect, canvas);
        let mut cmds: Vec<EngineCommand> = Vec::new();
        let mut touches: Vec<(u64, egui::TouchPhase, Pos2)> = Vec::new();
        let mut focused = true;
        let wants_kb = ctx.egui_wants_keyboard_input();
        ctx.input(|i| {
            focused = i.focused;
            let m = i.modifiers;
            cmds.push(EngineCommand::Modifiers {
                shift: m.shift,
                ctrl: m.ctrl,
                alt: m.alt,
            });
            cmds.push(EngineCommand::Focus(i.focused));
            for ev in &i.events {
                match ev {
                    egui::Event::Touch { id, phase, pos, .. } => {
                        touches.push((id.0, *phase, *pos));
                    }
                    egui::Event::Key {
                        key,
                        pressed,
                        repeat,
                        ..
                    } if !wants_kb => {
                        if *key == egui::Key::BrowserBack {
                            if *pressed {
                                cmds.push(EngineCommand::Stop);
                            }
                            continue;
                        }
                        if let Some(code) = engine::map_key(*key) {
                            if *pressed {
                                cmds.push(EngineCommand::KeyDown(code, *repeat));
                            } else {
                                cmds.push(EngineCommand::KeyUp(code));
                            }
                        }
                    }
                    egui::Event::Text(text) if !wants_kb => {
                        for ch in text.chars() {
                            if !ch.is_control() {
                                cmds.push(EngineCommand::KeyPress(ch as i64));
                            }
                        }
                    }
                    egui::Event::Ime(egui::ImeEvent::Commit(text)) if !wants_kb => {
                        for ch in text.chars() {
                            if !ch.is_control() {
                                cmds.push(EngineCommand::KeyPress(ch as u32 as i64));
                            }
                        }
                    }
                    _ => {}
                }
            }
        });
        let now = Instant::now();
        let now_ms = self.session_clock.elapsed().as_millis() as u64;
        let mut actions: Vec<GestureAction> = Vec::new();
        let mut save_prefs = false;
        let modal_ui = self.vpanel.settings_open || self.vpanel.picking.is_some();
        let had_touches = !touches.is_empty();
        for (id, phase, pos) in touches {
            match phase {
                egui::TouchPhase::Start => {
                    let claim = if modal_ui || ui_rects.iter().any(|r| r.contains(pos)) {
                        TouchClaim::Ui
                    } else if self.vpanel.edit_mode {
                        if vinput::hit_test(view_rect, &self.vprefs, pos).is_some() {
                            let _ = self.vkeys.edit_start(id, pos, view_rect, &mut self.vprefs);
                            TouchClaim::Keyboard
                        } else {
                            TouchClaim::Ui
                        }
                    } else if self.vprefs.keyboard_on {
                        if let Some(idx) = vinput::hit_test(view_rect, &self.vprefs, pos) {
                            self.vkeys.press(id, idx, pos, view_rect, &self.vprefs, &mut cmds);
                            TouchClaim::Keyboard
                        } else if self.vprefs.mouse_on {
                            TouchClaim::Mouse
                        } else {
                            TouchClaim::Game
                        }
                    } else if self.vprefs.mouse_on {
                        TouchClaim::Mouse
                    } else {
                        TouchClaim::Game
                    };
                    self.touch_claims.set(id, claim);
                    match claim {
                        TouchClaim::Mouse => {
                            self.touch_mouse
                                .on_touch(id, egui::TouchPhase::Start, pos, now, &mut actions);
                        }
                        TouchClaim::Game => {
                            let (x, y) = map(pos);
                            self.touch_gesture
                                .down(id, x as f32, y as f32, now_ms, &mut cmds);
                        }
                        _ => {}
                    }
                }
                egui::TouchPhase::Move => match self.touch_claims.get(id) {
                    Some(TouchClaim::Mouse) => {
                        self.touch_mouse
                            .on_touch(id, egui::TouchPhase::Move, pos, now, &mut actions);
                    }
                    Some(TouchClaim::Keyboard) => {
                        if self.vpanel.edit_mode {
                            if self.vkeys.edit_move(id, pos, view_rect, &mut self.vprefs) {
                                save_prefs = true;
                            }
                        } else {
                            self.vkeys
                                .move_pointer(id, pos, view_rect, &self.vprefs, &mut cmds);
                        }
                    }
                    Some(TouchClaim::Game) => {
                        let (x, y) = map(pos);
                        self.touch_gesture
                            .move_to(id, x as f32, y as f32, now_ms, &mut cmds);
                    }
                    _ => {}
                },
                egui::TouchPhase::End | egui::TouchPhase::Cancel => {
                    match self.touch_claims.remove(id) {
                        Some(TouchClaim::Mouse) => {
                            self.touch_mouse.on_touch(id, phase, pos, now, &mut actions);
                        }
                        Some(TouchClaim::Keyboard) => {
                            if self.vpanel.edit_mode {
                                if self.vkeys.edit_end(id) {
                                    save_prefs = true;
                                }
                            } else {
                                self.vkeys.release_pointer(id, &mut cmds);
                            }
                        }
                        Some(TouchClaim::Game) => {
                            let (x, y) = map(pos);
                            if phase == egui::TouchPhase::End {
                                self.touch_gesture
                                    .up(id, x as f32, y as f32, now_ms, &mut cmds);
                            } else {
                                self.touch_gesture.cancel(id, now_ms, &mut cmds);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        if !focused {
            self.touch_mouse.release_all(&mut actions);
            self.vkeys.release_all(&mut cmds);
            self.touch_gesture.reset(&mut cmds);
            self.touch_claims.clear();
        }
        // Hold-still timer (150 ms -> left button pressed in place).
        self.touch_gesture.tick(now_ms, &mut cmds);
        if self.touch_gesture.needs_tick(now_ms) {
            ctx.request_repaint_after(Duration::from_millis(8));
        }
        if had_touches {
            // Visual state (pressed keys, cursor, flash) changed after this frame painted.
            ctx.request_repaint();
        }
        cmds.extend(gesture_commands(&actions, draw_rect, canvas));
        if save_prefs {
            self.vprefs.save(&self.data_dir);
        }
        if let Some(run) = self.running.as_ref() {
            for cmd in cmds {
                run.session.send(cmd);
            }
        }
    }

    // ---------- toasts ----------

    fn draw_toasts(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        self.toasts.retain(|t| t.expires > now);
        if self.toasts.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(250));
        egui::Area::new(egui::Id::unique("toasts"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::RIGHT_BOTTOM, [-18.0, -18.0])
            .show(ctx, |ui| {
                ui.vertical(|ui| {
                    for t in &self.toasts {
                        let color = match t.kind {
                            ToastKind::Success => theme::SUCCESS,
                            ToastKind::Error => theme::DANGER,
                            ToastKind::Info => theme::ACCENT,
                        };
                        egui::Frame::new()
                            .fill(theme::PANEL_STRONG)
                            .stroke(Stroke::new(1.0, color.gamma_multiply(0.7)))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::symmetric(14, 9))
                            .show(ui, |ui| {
                                ui.set_max_width(420.0);
                                ui.label(RichText::new(&t.text).size(13.0).color(theme::TEXT));
                            });
                    }
                });
            });
    }
}

fn section(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(theme::PANEL)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).size(14.0).strong().color(theme::ACCENT2));
            ui.add_space(4.0);
            add(ui);
        });
    ui.add_space(6.0);
}

fn stat_card(ui: &mut egui::Ui, label: &str, value: &str) {
    egui::Frame::new()
        .fill(theme::CARD)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(14, 9))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_min_width(128.0);
                ui.label(RichText::new(label).size(11.0).color(theme::DIM));
                ui.label(RichText::new(value).size(16.0).strong().color(theme::TEXT));
            });
        });
}

/// Fixed-width stat card for narrow (phone) layouts.
fn stat_card_width(ui: &mut egui::Ui, label: &str, value: &str, total_w: f32) {
    egui::Frame::new()
        .fill(theme::CARD)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_width((total_w - 24.0).max(40.0));
                ui.label(RichText::new(label).size(11.0).color(theme::DIM));
                ui.add(
                    egui::Label::new(RichText::new(value).size(15.0).strong().color(theme::TEXT))
                        .truncate(),
                );
            });
        });
}

// ---------- helpers ----------

/// Maps screen points to game canvas pixels for the letterboxed `draw_rect`.
fn canvas_mapper(draw_rect: Rect, canvas: (u32, u32)) -> impl Fn(Pos2) -> (i64, i64) {
    let (cw, ch) = (canvas.0.max(1) as f32, canvas.1.max(1) as f32);
    let sx = (draw_rect.width() / cw).max(0.0001);
    let sy = (draw_rect.height() / ch).max(0.0001);
    move |p: Pos2| -> (i64, i64) {
        let x = ((p.x - draw_rect.left()) / sx).clamp(0.0, cw - 1.0);
        let y = ((p.y - draw_rect.top()) / sy).clamp(0.0, ch - 1.0);
        (x as i64, y as i64)
    }
}

/// Translates touchpad gesture actions into engine input commands.
fn gesture_commands(
    actions: &[GestureAction],
    draw_rect: Rect,
    canvas: (u32, u32),
) -> Vec<EngineCommand> {
    let map = canvas_mapper(draw_rect, canvas);
    let mut cmds = Vec::new();
    for action in actions {
        match *action {
            GestureAction::Move(p) => {
                let (x, y) = map(p);
                cmds.push(EngineCommand::PointerMove(x, y));
            }
            GestureAction::Click(p, button) => {
                let (x, y) = map(p);
                let mb = match button {
                    ClickButton::Left => 0,
                    ClickButton::Right => 1,
                };
                cmds.push(EngineCommand::PointerMove(x, y));
                cmds.push(EngineCommand::PointerButton(mb, true, true));
                cmds.push(EngineCommand::PointerButton(mb, false, true));
            }
            GestureAction::DragStart(p) => {
                let (x, y) = map(p);
                cmds.push(EngineCommand::PointerMove(x, y));
                cmds.push(EngineCommand::PointerButton(0, true, true));
            }
            GestureAction::DragMove(p) => {
                let (x, y) = map(p);
                cmds.push(EngineCommand::PointerMove(x, y));
            }
            GestureAction::DragEnd(p) => {
                let (x, y) = map(p);
                cmds.push(EngineCommand::PointerMove(x, y));
                // A finished drag must not synthesize a click.
                cmds.push(EngineCommand::PointerButton(0, false, false));
            }
            GestureAction::Wheel(notches) => {
                if notches != 0 {
                    // Fingers dragged down (positive notches) = wheel up (-120),
                    // matching NimbusVN's touch / virtual-mouse wheel sign.
                    cmds.push(EngineCommand::Wheel(-notches * 120));
                }
            }
            GestureAction::ShowMenu => cmds.push(EngineCommand::ShowMenu),
        }
    }
    cmds
}

// On Android the cfg block below always returns, so the final fallback is
// unreachable there.
#[allow(unreachable_code)]
fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("KIRILUME_DATA_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata).join("app.kirilume.launcher");
        }
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join("Library/Application Support")
                .join("app.kirilume.launcher");
        }
    }
    #[cfg(target_os = "android")]
    {
        if let Some(files) = crate::android_data_dir() {
            return files.join("kirilume-data");
        }
        return PathBuf::from("/data/local/tmp/kirilume-data");
    }
    #[cfg(all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android")
    ))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            return PathBuf::from(xdg).join("app.kirilume.launcher");
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join(".local/share")
                .join("app.kirilume.launcher");
        }
    }
    PathBuf::from("kirilume-data")
}

/// Directory a file dialog should start in for `path`: the path itself when
/// it is an existing directory, otherwise its parent directory.
#[cfg_attr(any(target_os = "ios", target_arch = "wasm32"), allow(dead_code))]
fn start_dir_of(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let p = PathBuf::from(trimmed);
    if p.is_dir() {
        return trimmed.to_string();
    }
    p.parent()
        .map(|d| d.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn default_scan_path() -> String {
    #[cfg(target_os = "android")]
    {
        return "/storage/emulated/0/Games".to_string();
    }
    #[cfg(target_os = "ios")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join("Documents")
                .to_string_lossy()
                .into_owned();
        }
        return String::new();
    }
    #[allow(unreachable_code)]
    String::new()
}

fn fmt_duration(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 60 {
        return "不足 1 分钟".to_string();
    }
    let mins = secs / 60;
    if mins < 60 {
        return format!("{} 分钟", mins);
    }
    let hours = mins / 60;
    let rem = mins % 60;
    if hours < 24 {
        if rem == 0 {
            format!("{} 小时", hours)
        } else {
            format!("{} 小时 {} 分钟", hours, rem)
        }
    } else {
        format!("{} 天 {} 小时", hours / 24, hours % 24)
    }
}

fn fmt_ago(secs: i64) -> String {
    let s = secs.max(0);
    if s < 60 {
        "刚刚".to_string()
    } else if s < 3600 {
        format!("{} 分钟", s / 60)
    } else if s < 86400 {
        format!("{} 小时", s / 3600)
    } else {
        format!("{} 天", s / 86400)
    }
}

/// UTC `MM-DD HH:MM` from a unix timestamp (no chrono dependency).
fn fmt_datetime(ts: i64) -> String {
    let days = ts.div_euclid(86400);
    let rem = ts.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    let _ = y;
    format!(
        "{:02}-{:02} {:02}:{:02}",
        m,
        d,
        rem / 3600,
        (rem % 3600) / 60
    )
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

// ---------- scripted self test ----------

impl LauncherApp {
    fn selftest_step(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.selftest.take() else {
            return;
        };
        let target = std::env::var("KIRILUME_SELFTEST").unwrap_or_default();
        let target = target.trim().to_string();
        let mut finish: Option<bool> = None;
        match st.stage {
            0 => {
                if let Some(game) = self.games.iter().find(|g| g.title == target).cloned() {
                    self.start_game(ctx, game.id);
                    st.stage = 1;
                    st.last = Instant::now();
                } else if st.last.elapsed().as_secs() > 5 {
                    eprintln!("[selftest] FAIL game not found in library: {}", target);
                    finish = Some(false);
                }
            }
            1 => {
                if let Some(dlg) = &self.host_ui {
                    if let HostUiRequest::Message {
                        caption,
                        text,
                        buttons,
                    } = &dlg.request
                    {
                        let want_buttons = vec!["确定".to_string(), "取消".to_string()];
                        let ok = caption == "提示"
                            && text.starts_with("EGUI 测试消息")
                            && *buttons == want_buttons;
                        if ok {
                            if let Some(run) = &self.running {
                                run.session.bridge.answer(HostUiAnswer::Index(0));
                                self.host_ui = None;
                                eprintln!("[selftest] message box verified + answered (0)");
                                st.stage = 2;
                            }
                        } else {
                            eprintln!(
                                "[selftest] FAIL message dialog mismatch: caption={:?} text={:?} buttons={:?}",
                                caption, text, buttons
                            );
                            finish = Some(false);
                        }
                    } else {
                        eprintln!("[selftest] FAIL expected message dialog");
                        finish = Some(false);
                    }
                } else if st.last.elapsed().as_secs() > 10 {
                    eprintln!("[selftest] FAIL timeout waiting for message dialog");
                    finish = Some(false);
                }
            }
            2 => {
                if let Some(dlg) = &mut self.host_ui {
                    if let HostUiRequest::Input {
                        caption, initial, ..
                    } = &dlg.request
                    {
                        if caption == "名字" && initial == "初始值" {
                            dlg.input_text = "Hi".to_string();
                            if let Some(run) = &self.running {
                                run.session
                                    .bridge
                                    .answer(HostUiAnswer::Input(Some("Hi".to_string())));
                                self.host_ui = None;
                                eprintln!("[selftest] input box verified + answered (Hi)");
                                st.stage = 3;
                                st.menu_sent = false;
                            }
                        } else {
                            eprintln!(
                                "[selftest] FAIL input dialog mismatch: caption={:?} initial={:?}",
                                caption, initial
                            );
                            finish = Some(false);
                        }
                    } else {
                        eprintln!("[selftest] FAIL expected input dialog");
                        finish = Some(false);
                    }
                } else if st.last.elapsed().as_secs() > 10 {
                    eprintln!("[selftest] FAIL timeout waiting for input dialog");
                    finish = Some(false);
                }
            }
            3 => {
                if let Some(run) = &self.running {
                    if !st.menu_sent {
                        run.session.send(EngineCommand::ShowMenu);
                        st.menu_sent = true;
                        st.last = Instant::now();
                    }
                    if let Some(dlg) = &self.host_ui {
                        if let HostUiRequest::Menu { items } = &dlg.request {
                            if let Some(id) = find_menu_item(items, "函数命令") {
                                run.session.bridge.answer(HostUiAnswer::Item(Some(id)));
                                self.host_ui = None;
                                eprintln!("[selftest] in-game menu verified + picked 函数命令");
                                st.stage = 4;
                                st.last = Instant::now();
                            } else {
                                eprintln!("[selftest] FAIL menu item 函数命令 not found");
                                finish = Some(false);
                            }
                        } else {
                            eprintln!("[selftest] FAIL expected menu dialog");
                            finish = Some(false);
                        }
                    } else if st.last.elapsed().as_secs() > 10 {
                        eprintln!("[selftest] FAIL timeout waiting for menu dialog");
                        finish = Some(false);
                    }
                }
            }
            4 => {
                if let Some(dlg) = &self.host_ui {
                    if let HostUiRequest::Message { caption, text, .. } = &dlg.request {
                        let want = "CMD:函数命令(&F)|r=0|s=Hi";
                        if caption == "菜单回调" && text == want {
                            if let Some(run) = &self.running {
                                run.session.bridge.answer(HostUiAnswer::Index(0));
                                self.host_ui = None;
                                eprintln!("[selftest] menu command result verified (dialog answers echoed)");
                                st.stage = 5;
                                st.menu_sent = false;
                                st.last = Instant::now();
                            }
                        } else {
                            eprintln!(
                                "[selftest] FAIL menu command dialog: caption={:?} text={:?}",
                                caption, text
                            );
                            finish = Some(false);
                        }
                    } else {
                        eprintln!("[selftest] FAIL expected CMD message dialog");
                        finish = Some(false);
                    }
                } else if st.last.elapsed().as_secs() > 10 {
                    eprintln!("[selftest] FAIL timeout waiting for CMD dialog");
                    finish = Some(false);
                }
            }
            5 => {
                if let Some(run) = &self.running {
                    if !st.menu_sent {
                        run.session.send(EngineCommand::ShowMenu);
                        st.menu_sent = true;
                        st.last = Instant::now();
                    }
                    if let Some(dlg) = &self.host_ui {
                        if let HostUiRequest::Menu { items } = &dlg.request {
                            if let Some(id) = find_menu_item(items, "退出") {
                                run.session.bridge.answer(HostUiAnswer::Item(Some(id)));
                                self.host_ui = None;
                                eprintln!("[selftest] in-game menu picked 退出");
                                st.stage = 6;
                                st.last = Instant::now();
                            } else {
                                eprintln!("[selftest] FAIL menu item 退出 not found");
                                finish = Some(false);
                            }
                        } else {
                            eprintln!("[selftest] FAIL expected menu dialog");
                            finish = Some(false);
                        }
                    } else if st.last.elapsed().as_secs() > 10 {
                        eprintln!("[selftest] FAIL timeout waiting for exit menu dialog");
                        finish = Some(false);
                    }
                }
            }
            6 => {
                if self.running.is_none() {
                    let newest = self.history.first().map(|h| (h.title.clone(), h.exit_code));
                    let ok = matches!(&newest, Some((t, Some(0))) if *t == target);
                    if ok {
                        eprintln!("[selftest] session ended exit=0, back to library");
                        finish = Some(true);
                    } else {
                        eprintln!("[selftest] FAIL session result: {:?}", newest);
                        finish = Some(false);
                    }
                } else if st.last.elapsed().as_secs() > 10 {
                    eprintln!("[selftest] FAIL game did not exit after 退出");
                    finish = Some(false);
                }
            }
            _ => {}
        }
        if let Some(ok) = finish {
            eprintln!("[selftest] DONE ok={}", ok);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        self.selftest = Some(st);
    }
}

fn find_menu_item(items: &[UiMenuItem], prefix: &str) -> Option<i64> {
    for it in items {
        let (cap, _) = hud::clean_caption(&it.caption);
        if !it.children.is_empty() {
            if let Some(id) = find_menu_item(&it.children, prefix) {
                return Some(id);
            }
        } else if cap.starts_with(prefix) && it.enabled {
            return Some(it.id);
        }
    }
    None
}
