<div align="center">
  <img src="launcher/kirilume-ui/assets/icon.png" width="120" alt="Kirilume logo" />
  <h1>Kirilume</h1>
  <p><b>用 Rust 实现的 Kirikiri（krkr / XP3 + TJS2）视觉小说引擎</b>。</p>
  <p>
    <a href="https://github.com/kirilume/kirilume/actions/workflows/build.yml"><img src="https://img.shields.io/github/actions/workflow/status/kirilume/kirilume/build.yml?branch=main&style=flat-square&logo=github&label=build" alt="Build status" /></a>
    <a href="https://github.com/kirilume/kirilume/commits/main"><img src="https://img.shields.io/github/last-commit/kirilume/kirilume?style=flat-square&logo=git" alt="Last commit" /></a>
    <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/rust-1.70%2B-orange?style=flat-square&logo=rust" alt="Rust 1.70+" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue?style=flat-square" alt="License: MIT" /></a>
  </p>
  <p>
    <img src="https://img.shields.io/badge/Windows-x64-0078D6?style=flat-square&logo=windows&logoColor=white" alt="Windows x64" />
    <img src="https://img.shields.io/badge/Linux-x64%20AppImage-FCC624?style=flat-square&logo=linux&logoColor=black" alt="Linux x64 AppImage" />
    <img src="https://img.shields.io/badge/macOS-arm64-000000?style=flat-square&logo=apple&logoColor=white" alt="macOS arm64" />
    <img src="https://img.shields.io/badge/Android-arm64%20APK-3DDC84?style=flat-square&logo=android&logoColor=white" alt="Android arm64 APK" />
    <img src="https://img.shields.io/badge/iOS-arm64%20IPA-000000?style=flat-square&logo=apple&logoColor=white" alt="iOS arm64 IPA" />
    <img src="https://img.shields.io/badge/Web-wasm%20%2B%20OPFS-654FF0?style=flat-square&logo=webassembly&logoColor=white" alt="Web (wasm + OPFS)" />
  </p>
</div>

---

游戏管理启动器见 [`launcher/`](launcher/README.md)。

## 🧱 Crate 布局

| crate | 作用 |
|---|---|
| `tjs2` | TJS2 脚本引擎：值模型、对象 Arena、词法/语法/编译器、字节码 VM、内建类 |
| `emote` | E-mote 共享核心移植：PSB 读取、几何、物理、渲染数据 |
| `krkr-core` | 引擎核心：`main/` 主循环与宿主状态、`filesystem/` XP3 与存储、`media/` 图片/字体/音频/视频、`classes/` 原生类、`render/` 软件合成/转场/GPU 呈现 |
| `krkr-plugin` | Rust 原生内部插件（extrans、DrawDeviceD3D、KAGParserEx、E-mote 等，一个模块对应一个原版插件） |
| `krkr-vfs` | 零依赖虚拟文件系统：`ReadAt` / `Vfs` 抽象、块缓存与整文件 LRU、wasm 下的 OPFS 后端 |
| `krkr-app` | 命令行入口 `kirilume`（`run` / `check` / `image` / `run-data`） |
| `krkr-web` | wasm32 无头宿主：在 OPFS 上启动引擎（WebGPU 可用时走 wgpu 异步渲染与回读）并向 canvas 输出 RGBA 帧 |

## 🚀 快速开始

### 下载

CI 在 PR / push / tag 时构建各平台产物，在 Actions run 的 **Artifacts** 中下载：

| 平台 | Artifact | 内容 |
|---|---|---|
| Windows x64 | `kirilume-windows-x64` | `kirilume-launcher.exe`、`kirilume.exe`、`ffmpeg.dll` |
| Linux x64 | `kirilume-linux-x64` | `kirilume-linux-x64.AppImage`、`kirilume-linux-x64.tar.gz` |
| macOS arm64 | `kirilume-macos-arm64` | `kirilume-macos-arm64.tar.gz`（启动器、CLI、`libffmpeg.dylib`） |
| Android arm64 | `kirilume-android-arm64` | `kirilume-android-arm64.apk` |
| iOS arm64 | `kirilume-ios-arm64` | `kirilume-ios-arm64.ipa`（ad-hoc 签名，真机需自签安装） |

### 构建

```bash
cargo test --workspace                                   # 单元 + 脚本测试
cargo build --release --workspace                        # CLI：target/release/kirilume(.exe)

cd launcher
cargo build -p kirilume-ui --release                     # 启动器：target/release/kirilume-launcher(.exe)
```

Linux 桌面依赖：`pkg-config libasound2-dev libxkbcommon-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev`；Android 打包见 [`launcher/README.md`](launcher/README.md#android)，iOS 打包见 [`launcher/README.md`](launcher/README.md#ios)。
FFmpeg 运行时库不随仓库提交，CI 构建时自动打包；本地可用 `scripts/ci/build-ffmpeg-*.sh` 构建后放到可执行文件旁。

```bash
cargo run --bin kirilume -- check path/to/scripts        # 批量编译检查 TJS2
cargo run --bin kirilume -- run path/to/script.tjs --print-result
cargo run --bin kirilume -- image path/to/pic.png
cargo run --bin kirilume -- run-data path/to/game_dir_or_data.xp3
```

> 无参数启动或把游戏目录 / `.xp3` 拖到 exe 上也可直接运行；`-offscreen` / `-silent` 可静默运行。

## 🌐 Web（wasm）

引擎与启动器均可编译为 `wasm32-unknown-unknown` 在浏览器运行：文件系统由 **OPFS** 承载（Worker 内同步句柄），
引擎以无头方式启动并输出 RGBA 帧，启动器用 eframe WebGL 呈现界面。构建与本地运行方式见 [docs/web.md](docs/web.md)。

## 📚 文档

| 文档 | 内容 |
|---|---|
| [docs/architecture.md](docs/architecture.md) | 总体架构、crate 依赖、启动流程、输入路由、内嵌会话与宿主 UI |
| [docs/tjs2.md](docs/tjs2.md) | TJS2 引擎设计、语言特性、内建类、原生类注册、宿主集成 |
| [docs/plugins.md](docs/plugins.md) | 插件体系、已移植插件清单、新增插件指南 |
| [docs/rendering.md](docs/rendering.md) | 图层合成、转场、GPU 呈现、DrawDevice、E-mote、图片/字体/音频/视频 |
| [docs/filesystem.md](docs/filesystem.md) | XP3 归档、存储解析顺序、虚拟介质、过滤钩子、XP3 示例工具 |
| [docs/cli-and-env.md](docs/cli-and-env.md) | CLI 子命令、构建与测试、环境变量与调试开关 |
| [docs/web.md](docs/web.md) | Web / wasm：OPFS 文件系统后端、无头引擎宿主、启动器 wasm 与本地运行 |

## 🤝 贡献

欢迎 Issue 和 PR。

## 📄 许可证

[MIT](LICENSE)。
