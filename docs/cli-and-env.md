# CLI 与环境变量

## `kirilume` 命令行

`crates/krkr-app/src/main.rs`（`clap`）。

| 子命令 | 说明 |
|---|---|
| `kirilume run <file.tjs> [--print-result]` | 编译并执行 TJS2 脚本，可选打印完成值 |
| `kirilume check <dir\|file> [--max-errors N]` | 仅编译检查目录/文件下的 `.tjs`（默认最多显示 20 个错误，0 为不限）；有失败则退出码 1 |
| `kirilume image <file>` | 解码图片（PNG/JPEG/BMP/TLG）并打印宽高与字节数 |
| `kirilume run-data <path>` | 从数据目录或 `.xp3` 启动游戏（winit 窗口主循环） |

便捷行为：

- 第一个参数不是子命令时自动补 `run-data`（可把游戏目录/`.xp3` 拖到 exe 上）；
- 无参数启动：在可执行文件目录与当前目录查找 `data.xp3`，再找 `startup.tjs`，找到即运行；
- `-offscreen` / `--offscreen`：隐藏窗口、不呈现（等价 `KRKR_RS_OFFSCREEN=1`）；
- `-silent` / `--silent`：静音（等价 `KRKR_RS_SILENT=1`）。

主线程固定 64MB 栈（脚本递归较深时用），`krkr_plugin::register_plugins()` 在进入 CLI 前统一注册插件。

## 构建与测试

在仓库根目录（workspace 含 5 个 crate）：

```bash
cargo build --workspace
cargo test --workspace
```

- Windows 上 `krkr-app/build.rs` 会把 `ffmpeg.dll` 复制到输出目录以支持 `ffmpeg_backend` 的 movie 解码；
  查找顺序见 `scripts/ffmpeg_build.rs`：`KRKR_FFMPEG_DLL` → `crates/krkr-app/ffmpeg.dll` → 根目录 `ffmpeg.dll` →
  `vendor/ffmpeg/ffmpeg.dll`；找不到仅给出 cargo warning，纯 Rust 后端仍可用。可用 `KRKR_FFMPEG_DLL` 指定路径。
- 本机若访问 crates.io 受阻（Windows schannel 证书吊销等），依赖已在本地 registry 缓存，
  可加 `--offline`；无需改代码。
- 启动器是独立 workspace（`launcher/`），桌面与 Android 构建见 [launcher/README.md](../launcher/README.md)。
  Android 构建脚本 `launcher/scripts/build-android-lib.mjs` 交叉编译 `kirilume-ui`（cdylib → `libkirilume_ui.so`）。

## 环境变量

### 运行模式

| 变量 | 作用 |
|---|---|
| `KRKR_RS_OFFSCREEN` | 隐藏窗口运行（不创建可见窗口/不呈现）；`0/false/no` 为关 |
| `KRKR_RS_SILENT` | 静音（不初始化音频输出）；`0/false/no` 为关 |
| `KRKR_FS_CACHE_MB` | 每个挂载 XP3 归档的读缓存大小（MiB，默认 16；`0` 关闭）；块级 LRU，放在 `filesystem::vfs::CachedReadAt` |
| `KRKR_FS_FILE_CACHE_MB` | 散包文件 / 存档（`savedata/*.ksd`）整文件 LRU 缓存大小（MiB，默认 8；`0` 关闭）；写/复制/删除自动失效，`filesystem::vfs::CachedVfs` |
| `KRKR_RS_AUTOTEST` | 自动化测试模式：`OFFSCREEN`/`SILENT` 的默认值变为开；`AutoTest.atOffscreen()` 返回真；`=1` 时启动即链接 `autotest.dll` |
| `KRKR_RS_AT_HARNESS=<path.tjs>` | 启动完成（startup.tjs 之后、进入主循环前）执行 harness 脚本；同样视为 AutoTest |
| `KRKR_RS_AUTO_EXIT_MS=<ms>` | 主循环到达指定毫秒后自动退出（配合截图/回归） |
| `KRKR_RS_SHOT=<path.png>` | 退出时把最后一帧画布保存为 PNG（可与 `AUTO_EXIT_MS` 联用） |

`AutoTest` 插件（`autotest.dll`）提供脚本侧自动化：`capture` / `captureWindow` / `setWindowSize` / `write` /
`pump` / `click` / `moveTo` / `mouseDown` / `mouseUp` / `keyDown` / `keyUp` / `tapKey` / `type` / `wheel` / `quit` 等，
在 offscreen 模式下能驱动整个游戏循环。

### 渲染

| 变量 | 作用 |
|---|---|
| `KRKR_RS_RENDER=software`（或 `sw`/`0`/`off`） | 强制软件渲染：关闭 wgpu 图层合成与 D3D 插件 GPU 路径，用 CPU 合成/软件网格光栅 |
| `KRKR_RS_GPULAYERS=0`（或 `off`/`software`） | 只关闭核心图层树的 GPU 合成（仍可 GPU 呈现） |
| `KRKR_RS_GPU_PRESENT=1` | offscreen 运行时也强制走 GPU 呈现（默认 offscreen 跳过呈现） |

### 调试

| 变量 | 作用 |
|---|---|
| `KRKR_RS_TRACE_TJSFUNC=name1,name2` | 跟踪指定 TJS 函数调用（进入/退出/结果） |
| `KRKR_RS_TRACE_METHODS=name1,name2` | 跟踪指定成员方法调用 |
| `KRKR_RS_DEBUG_EMOTE` | 打印 E-mote `Motion` 插件 API 调用轨迹 |
| `KRKR_RS_EDUMP` | `emotedump` 示例打印图标原始 chunk 细节 |

### 构建 / 启动器

| 变量 | 作用 |
|---|---|
| `KRKR_FFMPEG_DLL` | 构建期指定要复制的 `ffmpeg.dll` 路径（Windows） |
| `KIRILUME_DATA_DIR` | 启动器数据目录覆盖（默认 `%APPDATA%\app.kirilume.launcher` 等） |

## 示例与调试工具

- `crates/krkr-core/examples/`：`xplist`、`xpget`、`dump`、`xpstrings`、`rgba2png`（说明见 [filesystem.md](filesystem.md)）。
  运行方式：`cargo run -p krkr-core --example xplist -- path/to/data.xp3`。
- `crates/krkr-plugin/examples/emotedump.rs`：解析并打印 E-mote PSB 的源/动作/时间线/眼睛控制信息。
- `crates/tjs2/tests/`：`cargo test -p tjs2` 可直接回归脚本语义。
