# Web / wasm

引擎与启动器都可以编译到 `wasm32-unknown-unknown` 在浏览器里运行，文件系统由
**OPFS**（Origin Private File System）承载，GPU 渲染通过 **WebGPU**（wgpu 的
`webgpu` 后端）。设计要点：

```
页面 / Worker
└── globalThis.__krkr_opfs（Worker 安装的 JS 导入对象：OPFS 桥 + 日志 + 时钟）
      ├── krkr-vfs::opfs（OpfsVfs / OpfsReadAt）      ← 引擎存储层的 wasm 后端
      └── krkr-web（无头宿主 cdylib，wasm-bindgen 导出）← 启动 krkr-core 引擎
```

## 层次

| crate / 目录 | 作用 |
|---|---|
| `krkr-vfs` | 零依赖 VFS 层；`cfg(wasm32)` 下的 `opfs` 模块通过 wasm-bindgen 的 `js_namespace = ["globalThis", "__krkr_opfs"]` 调用 Worker 提供的 JS 函数（字符串 / `Uint8Array` / `BigInt`），实现 `OpfsVfs`（`Vfs`）与 `OpfsReadAt`（`ReadAt`，XP3 随机读）：写入/复制/删除先落内存 overlay 再由 JS 队列持久化；读先查 overlay 再走 Worker 启动时预打开的 `FileSystemSyncAccessHandle` |
| `krkr-web` | `cdylib`（wasm-bindgen）：`kirilume_web_init_gpu()` 异步创建 WebGPU 适配器/设备；`kirilume_web_boot()` 用 `OpfsVfs`（外层套 `CachedVfs`）以 `/game` 为基目录 `EmbeddedGame::boot_on_vfs` 启动游戏并注册全部原生插件（含 DrawDeviceD2D/D3D）；`kirilume_web_tick()` **async** 推进并渲染（WebGPU 可用时走 wgpu 层合成 + `map_async` 异步回读，否则回退软件合成）；`kirilume_web_take_frame()` 取回 RGBA 帧，页面 canvas 用 `putImageData` 呈现；`kirilume_web_click()` 注入点击 |
| `launcher/kirilume-ui` | 启动器 wasm：eframe **glow（WebGL2）** 渲染 + `web-time` 时钟；游戏库使用内存 `fs` 垫片，中文字体随 wasm 打包（`resources/DroidSansFallback.ttf`）；页面内联 `globalThis.__krkr_opfs` 桩（日志 / 时钟 / OPFS 空实现） |

## wasm 平台适配（krkr-core / krkr-plugin）

- `Cargo.toml`：`softbuffer / pollster / cpal / libloading` 只挂在非 wasm 目标；wasm 下不编译 `main::app`（winit 主循环）、`render::gpu_present`、`media::ffmpeg_backend`，`audio_engine` 退化为无输出的混音器（voice 仍按时间推进）；`winit / wgpu` 在 wasm 下可用（wgpu `webgpu` 特性 + `fragile-send-sync-non-atomic-wasm`）
- `util`：`Instant` 用 JS `performance.now()`，`unix_now()` 用 `Date.now()`（`std::time` 在 wasm32-unknown-unknown 会 panic），`log_line`/`sleep_ms` 走 JS 日志/空操作
- 启动流程抽到 `main::boot`（`boot_vm_with_vfs` 可注入任意 `Vfs`；`patch.tjs` / `AfterStartup.tjs` 也走 Vfs）
- 目录启动自动定位主归档：优先 `data.xp3`，否则经 `Vfs::list_dir`（wasm 下是 JS `opfs_list_dir`）在目录里找包含 `startup.tjs` 的非 patch `*.xp3`（`main.xp3`、`启动游戏.xp3` 等），主包不再限定叫 data.xp3
- **wgpu / WebGPU**：`render::wgpu_ctx` 与 `render::wgpu_layers` 在 wasm 下照常编译。适配器/设备创建改成 `new_inner_async`（native 用 `pollster::block_on` 包装成同步 `new_inner`，wasm 走 `init_global_async`）；帧读回拆成 `read_frame_async`（native 仍是 `mpsc + device.poll`，wasm 是 `map_async` 回调唤醒 `Waker` 的 future）；`window` / `layer_core` 增加 `gpu_capture_async` → `capture_window_views_async` 异步捕获链，`EmbeddedGame::render_rgba_async` 在有 wgpu host 时优先异步 GPU 捕获；WGSL 遵循 WebGPU 统一控制流规则（`textureSample` 提前到分支外）
- `krkr-plugin`：DrawDeviceD2D（tiny-skia 软渲染）完整支持 wasm；DrawDeviceD3D 在 wasm 下使用真实 wgpu 路径，`gpu_capture_async` 走 `d3d_gpu_capture_async`（WebGPU 异步回读）；脚本同步接口 `capture(layer, index >= 5000000)` 在 wasm 上回退软件合成

## 构建

```bash
rustup target add wasm32-unknown-unknown
# 需要与 Cargo.lock 中 wasm-bindgen 同版本的 CLI（当前 0.2.131）

# 引擎 wasm 宿主
cargo build --release --target wasm32-unknown-unknown -p krkr-web
wasm-bindgen --target web --no-typescript --out-name krkr_web \
  --out-dir crates/krkr-web/web/pkg \
  target/wasm32-unknown-unknown/release/krkr_web.wasm

# 启动器 wasm
cargo build --manifest-path launcher/Cargo.toml -p kirilume-ui --lib --release --target wasm32-unknown-unknown
wasm-bindgen --target web --no-typescript --out-name kirilume_ui \
  --out-dir launcher/kirilume-ui/web/pkg \
  launcher/target/wasm32-unknown-unknown/release/kirilume_ui.wasm
```

CI 的 `web-wasm` job 会自动完成以上构建并上传 `kirilume-web-wasm` 产物
（`engine/`、`launcher/`）。

## 本地运行

```bash
# 引擎跑真实（散包）游戏：把游戏目录喂给服务器，Worker 会先把它种进 OPFS
node crates/krkr-web/web/serve.mjs --port 8138 --game-dir /path/to/your_game
# 打开 http://127.0.0.1:8138/ —— canvas 显示游戏画面，日志面板有 KAG 启动信息与 WebGPU 状态

# 启动器 wasm
node launcher/kirilume-ui/web/serve.mjs 8139
```

无头验证提示：WebGPU 用 `--enable-unsafe-webgpu --use-webgpu-adapter=swiftshader`（SwiftShader 软件适配器，
日志出现 `kirilume-web: WebGPU ready: … (BrowserWebGpu)`）；WebGL 需
`--use-gl=angle --use-angle=swiftshader --enable-unsafe-swiftshader`；
OPFS 同步句柄只在 Worker 可用，且同一文件同一时刻只能有一个打开的句柄（Worker 在启动失败时会主动释放已打开句柄）。

## 现状与限制

- 引擎 wasm 启动时先 `kirilume_web_init_gpu()` 异步创建 WebGPU device：成功则 `render_rgba_async` 走
  wgpu 层合成 + 异步 `map_async` 读回（D2D / D3D 插件均已注册，D3D 窗口走异步 GPU 捕获）；浏览器无
  WebGPU 时自动回退软件合成（RGBA 帧输出）。
- 启动器 wasm 目前是**界面 + 内存游戏库**（`core/store.rs` 的 wasm `fs` 垫片）：添加/扫描游戏、
  封面、内嵌启动游戏需要接 OPFS 与 Worker（可复用 `krkr-web` 的方案）；游戏运行线程在 wasm 下不可用。
- `fstat` 插件等用到 `SystemTime` 的脚本接口在 wasm 上未适配（KAG3 示例不涉及）。
