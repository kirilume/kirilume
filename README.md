# Kirilume

Kirilume —— 用 Rust 实现的 Kirikiri（krkr，XP3 + TJS2 视觉小说引擎），可直接运行原版游戏与脚本。
桌面与 Android 启动器见 [`launcher/`](launcher/README.md)。

## Crate 布局

| crate | 作用 |
|---|---|
| `tjs2` | TJS2 脚本引擎：值模型、对象 Arena、词法/语法/编译器、字节码 VM、内建类（**零外部依赖**） |
| `emote` | E-mote 共享核心移植：PSB 读取、几何、物理、渲染数据（**零外部依赖**） |
| `krkr-core` | 引擎核心：`main/` 主循环与宿主状态、`filesystem/` XP3 与存储、`media/` 图片/字体/音频/视频、`classes/` 原生类、`render/` 软件合成/转场/GPU 呈现 |
| `krkr-plugin` | Rust 原生内部插件（extrans、DrawDeviceD3D、KAGParserEx、E-mote 等，一个模块对应一个原版插件） |
| `krkr-app` | 命令行入口 `kirilume`（`run` / `check` / `image` / `run-data`） |

设计约定：`tjs2` 是自包含的脚本运行时，**刻意保持零外部依赖**；解码库、平台库等只属于其他 crate。

## 快速开始

```bash
cargo test --workspace                                   # 单元 + 脚本测试
cargo run --bin kirilume -- check path/to/scripts        # 批量编译检查 TJS2
cargo run --bin kirilume -- run path/to/script.tjs --print-result
cargo run --bin kirilume -- image path/to/pic.png
cargo run --bin kirilume -- run-data path/to/game_dir_or_data.xp3
```

> 无参数启动或把游戏目录 / `.xp3` 拖到 exe 上也可直接运行；`-offscreen` / `-silent` 可静默运行。

## 文档

| 文档 | 内容 |
|---|---|
| [docs/architecture.md](docs/architecture.md) | 总体架构、crate 依赖、启动流程、输入路由、内嵌会话与宿主 UI |
| [docs/tjs2.md](docs/tjs2.md) | TJS2 引擎设计、语言特性、内建类、原生类注册、宿主集成 |
| [docs/plugins.md](docs/plugins.md) | 插件体系、已移植插件清单、新增插件指南 |
| [docs/rendering.md](docs/rendering.md) | 图层合成、转场、GPU 呈现、DrawDevice、E-mote、图片/字体/音频/视频 |
| [docs/filesystem.md](docs/filesystem.md) | XP3 归档、存储解析顺序、虚拟介质、过滤钩子、XP3 示例工具 |
| [docs/cli-and-env.md](docs/cli-and-env.md) | CLI 子命令、构建与测试、环境变量与调试开关 |
