# 架构

Kirilume 是用 Rust 实现的 Kirikiri（krkr，XP3 + TJS2 视觉小说引擎），可直接运行原版游戏与脚本。
项目由 5 个 crate 组成，启动器是独立的 workspace。

## Crate 依赖

```
krkr-app (CLI: kirilume)
└── krkr-core ── tjs2            引擎核心 + 脚本运行时
    └── emote                    零依赖的 E-mote 共享核心
krkr-plugin ── krkr-core, tjs2, emote   原版内部插件的 Rust 移植
launcher/kirilume-ui (egui 启动器，独立 workspace)
└── krkr-core, krkr-plugin
```

设计约定：

- `tjs2` 是自包含的脚本运行时，**刻意保持零外部依赖**：词法/语法/编译器/VM/内建类全部自研。
- `emote` 同样零依赖（纯安全 Rust）：PSB 读取、几何、物理、渲染数据生成，供引擎与插件共用。
- 解码库、平台库（winit/wgpu/cpal/softbuffer/symphonia…）只出现在 `krkr-core` 与 `krkr-plugin`。

## krkr-core 分层

| 目录 | 职责 | 关键模块 |
|---|---|---|
| `main/` | 启动与主循环、宿主状态、插件注册表、输入 | `app.rs`（`run_game`，winit 事件循环）、`embed.rs`（`EmbeddedGame` 内嵌会话）、`host.rs`（`Host`/`HostHandle`）、`host_ui.rs`（`HostUi` 钩子）、`plugin.rs`（`PluginDef` 注册/链接/回滚）、`input.rs`（VK 映射与事件投递）、`init_consts.tjs` |
| `filesystem/` | 归档与存储解析 | `archive/`（XP3 容器）、`storage.rs`（`StorageManager`，`Storages.*` 语义）、`xp3filter.rs`（过滤钩子接口）、`lz4.rs`、`psbfile.rs`（`psb://` 介质） |
| `media/` | 图片、字体、音频、视频 | `image/`（PNG/JPEG/BMP/TLG5/TLG6 + 插件解码器钩子）、`font/`（ab_glyph/ttf-parser + 系统字体）、`audio/`（WAV/TCWF/Opus/Symphonia 解码）、`audio_engine.rs`（混音与输出，cpal）、`video.rs`（MP4 解复用 + 纯 Rust H.264）、`ffmpeg_backend.rs`（动态加载 `ffmpeg.dll` 的 movie 后端）、`movie.rs`（可替换 demuxer/decoder 注册表）、`phase_vocoder.rs` |
| `classes/` | 原生类绑定 | `System`/`Debug`/`Storages`/`Scripts`/`Plugins`/`Console`/`Controller`/`Clipboard`/`Pad`、`Layer`（`layer_core.rs` 状态 + `layer.rs` / `layer_methods.rs` / `layer_input.rs` / `layer_movie.rs`）、`Window`/`BasicDrawDevice`、`Bitmap`/`Rect`/`ImageFunction`、`Font`、`MenuItem`、`Timer`/`AsyncTrigger`、`KAGParser`、`WaveSoundBuffer`/`WaveFlags`/`PhaseVocoder`/`CDDASoundBuffer`/`MIDISoundBuffer`、`VideoOverlay`、`BitmapLayerTreeOwner` |
| `render/` | 软件合成、转场、GPU 呈现 | `layer_blend.rs`（Photoshop 式混合模式、伸缩/仿射采样）、`transitions.rs`（`crossfade`/`universal`/`scroll` 默认转场）、`mesh.rs`（E-mote/D3D 共用的三角网格光栅器）、`simd/`（AVX2/NEON 行内核，运行时按 CPU 能力选择）、`gpu_present.rs`、`wgpu_layers.rs`（图层树 GPU 合成，失败/不支持时回退软件）、`wgpu_ctx.rs`（每进程共享 wgpu 设备与表面） |

## 启动流程

`main::app::boot_vm(data_path)`：

1. 创建 `StorageManager`：确定 `System.exePath` / `dataPath`（`savedata/`），挂载 XP3 归档与散文件（见 [filesystem.md](filesystem.md)）。
2. 创建 `Vm`，把 `Host`（`HostHandle`，存在 `vm.host` 的 `NativeState` 槽位）与 `VmIo` 装入；`VmIo` 把脚本的 storage 读写回调到 `StorageManager`；创建 `Host` 时同时安装核心转场提供者（`crossfade`/`universal`/`scroll`）。
3. 注册 `krkr-core` 的全部原生类（`classes/`），执行 `init_consts.tjs`（层类型、光标、键码等原版 `TVPInitTJSScript` 常量）。
4. `load_internal_plugins`：按原版 `TVPLoadInternalPlugins` 顺序链接 `INTERNAL_PLUGINS`（`kirikiroid2.dll`、`xp3filter.dll`、`win32dialog.dll`、`varfile.dll`、`shrinkCopy.dll`）；`krkr_plugin::register_plugins()` 已在启动时把全部插件登记到注册表，其余插件由脚本通过 `Plugins.link` 按需链接（`KRKR_RS_AUTOTEST=1` 会自动链接 `autotest.dll`）。
5. 执行 `pre_startup` 钩子（内嵌宿主在这里安装 presenter / modal pump），再执行 `patch.tjs`（若存在）与 `startup.tjs`。
6. 进入主循环：每帧 tick（定时器、转场、音频、视频、GC），合成当前激活窗口，呈现到窗口/宿主。

脚本与引擎之间的状态分三层：

- **脚本对象**：`tjs2::Vm` 的 arena（见 [tjs2.md](tjs2.md)）。
- **引擎宿主状态** `Host`（`main/host.rs`，经 `HostHandle` 共享）：`storage`、启动时间、`exit_requested`/`close_requested`、字体缓存、音频引擎、活动转场表、已加载插件、presenter、窗口树根等。原生类用 `host_handle(vm)` 借出，**只在单次检查内借用**，不跨脚本回调持有（避免 `RefCell` 重入）。
- **插件/模块私有状态**：`vm.ext` 上的类型化 `NativeStore` 槽位，随 VM 销毁。

## 宿主交互 UI

`main/host_ui.rs` 定义 `HostUi` trait（`message_box` / `input_box` / `popup_menu`），由宿主进程通过 `set_host_ui` 注册：

- `System.inform` → `message_box`
- `System.inputString` → `input_box`
- `MenuItem.popup` / 游戏内菜单（F1 或宿主触发）→ `popup_menu`

CLI 的独立窗口模式用原生对话框/自绘菜单实现；启动器用 egui 模态实现。未注册 `HostUi`（或 offscreen / AutoTest 运行）时调用方保持无交互的默认返回值，脚本结果确定。

## 输入路由

与参考 `TVPWindow` / `WindowManager` 同一管线：

```
OS 事件 → 窗口级回调（onMouseDown / onKeyDown / onMouseWheel / onTouch…）
        → DrawDevice → LayerManager 图层树路由
          （键盘/滚轮给 focus 层，鼠标给捕获层或命中测试层）
```

`main/input.rs` 负责按键名 ←→ Windows VK 码映射与事件投递。
`main/embed.rs` 把同一套逻辑实现为 `&mut Vm` 自由函数：

`pointer_move` / `pointer_button` / `pointer_button_ex` / `wheel` / `key_down` / `key_up` / `key_press` / `set_modifiers` / `touch` / `set_active` / `show_window_menu` / `request_stop` / `exit_requested`

`run_game` 的独立窗口路径和 `EmbeddedGame` 都调用这些函数，输入行为完全一致。

## 内嵌会话（启动器 / 外部宿主）

winit 每进程只能有一个 `EventLoop`，所以启动器不能调用 `run_game`。`main/embed.rs` 的 `EmbeddedGame` 把游戏会话拆成宿主可驱动的步骤：

| API | 作用 |
|---|---|
| `boot(path)` / `boot_with(path, pre_startup)` | 启动 VM + Host + startup 脚本；`pre_startup` 在 startup 之前运行（用于提前安装 presenter / modal pump，让启动阶段的 `Window.showModal` 也能工作） |
| `tick()` | 推进定时器、转场、音频、视频、GC，返回是否仍存活 |
| `render_rgba(force)` | 返回当前激活窗口帧 `(w, h, RGBA8)` |
| 输入方法 | 见上节自由函数的同名方法 |
| `request_stop()` / `exit_requested()` | 请求/查询退出 |
| `set_presenter(f)` | 脚本进入嵌套模态循环（`Window.showModal`）期间持续推帧 |
| `set_modal_pump(f)` | 模态循环内由宿主轮询输入并调用上面的自由函数，保证模态窗口可交互 |

线程模型：启动器 UI 主线程跑 eframe；引擎在专用 worker 线程跑 `EmbeddedGame`，帧/宿主 UI 请求经通道往返，阻塞的宿主 UI 模态不会卡住 UI 线程。详见 [launcher/README.md](../launcher/README.md)。

## 插件系统

原生内部插件不加载任何动态库：每个插件是一个静态 `PluginDef`，注册回调向 `PluginContext` 注册原生类、全局函数、转场提供者、归档格式、图片/音频解码器、XP3 过滤钩子等资源；`Plugins.link` 时执行并记录资源，失败回滚，`Plugins.unlink` 逆序撤销。详见 [plugins.md](plugins.md)。

## 渲染与媒体

默认路径：CPU 软件合成（SIMD 加速）出 RGBA 帧 → `GpuPresenter` 上传纹理由 wgpu 缩放/letterbox 呈现；`DrawDeviceD3D`/`DrawDeviceD2D` 插件和 E-mote 另有 GPU 管线。`KRKR_RS_RENDER=software` 可强制全软件路径。详见 [rendering.md](rendering.md)。
