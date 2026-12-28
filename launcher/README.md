# Kirilume Launcher

[Kirilume](../README.md)（krkr / XP3+TJS 视觉小说引擎）的跨平台启动器，基于 **egui + eframe（winit + wgpu）**，纯 Rust 单进程。
管理 XP3 游戏库、记录游玩历史与时长，并把引擎直接内嵌在启动器窗口里运行。

## 特性

- **游戏库**：自动探测 XP3 归档与解包工程（`startup.tjs`）。文件夹型游戏按
  `data.xp3` → 含 `startup.tjs` 的 xp3（跳过 `patch*.xp3` 叠加包）→ 解包 `startup.tjs` → 其它 xp3
  的顺序找主包，标题取文件夹名；「添加游戏」可选 `.xp3` 文件或扫描文件夹；详情页可手动指定主包
  （例如 `启动游戏.xp3`）、改标题 / 标签 / 封面、移除游戏
- **单窗口单进程运行游戏**：游戏渲染到启动器窗口内的画布纹理（1:1 像素、等比居中），
  引擎跑在同一进程的专用工作线程上（`krkr_core::main::EmbeddedGame`），不派生新进程、
  也不需要第二个 winit 事件循环
- **宿主交互 UI**：`System.inform`（提示框）、`System.inputString`（输入框）与游戏内菜单
  （`Window.menu` / `MenuItem.popup`，桌面 F1、触屏三指呼出）全部由 egui 模态直接绘制在
  游戏画面上，桌面与移动端同一套 UI
- **移动端触控手势与虚拟控件（可选）**：默认触摸模式自带完整手势（轻点=左键、拖动=移动
  鼠标指针、按住 ≥150ms=左键按下、长按 ≥350ms 后拖动=按住左键拖拽、双指轻点=右键、双指上下
  滑=滚轮、三指=游戏内菜单，拖动后松手不再合成点击）；游戏内右上角悬浮工具条
  （`鼠标 / 键盘 / 输入法 / 设置 / 收起`，可收成圆形 `≡`，也可彻底隐藏，在启动器「设置 → 手机虚拟控件」中重新开启）可独立开关两套虚拟控件：
  - **虚拟鼠标**：触控板手感——单指拖动移动光标（hover）、轻点左键、长按后拖动=按住左键
    拖拽、双指轻点右键、双指上下滑滚轮、三指呼出游戏内菜单；绘制光标 / 拖拽圈 / 点击光圈 /
    操作提示（提示随工具栏收起而隐藏）
  - **虚拟键盘**：默认键位（方向盘 + ABXY + L/R + 菜单/跳过胶囊键），支持多指同时按键、
    「调整布局」拖动位置 / 缩放 / 删除 / 从键位目录新增、逐键改键位映射、透明度 / 手柄大小 /
    光标大小 / 提示开关、恢复默认键位 / 重置全部；键位与开关持久化到 `vinput.json`
  键盘按键优先于虚拟鼠标，两者之外的触摸仍按当前模式处理（虚拟鼠标开启时接管其余触摸）
- **时长与历史**：启动即记录会话，退出结算时长 / 退出码；历史时间线、统计卡片（累计时长 /
  启动次数 / 近 7 天 / 游戏数）；运行中可随时停止
- **多引擎扩展点**：`EngineDetector` 注册表；当前内置 `krkr`，新引擎只需加检测器

## 快速开始（桌面）

前置：Rust stable（Linux 还需 X11/Wayland 开发库）。

```bash
cd launcher
cargo run -p kirilume-ui --release        # 直接运行
cargo build -p kirilume-ui --release      # 产物：target/release/kirilume-launcher.exe
```

启动器已内嵌 krkr-core，装完即可启动游戏，无需另行构建引擎。
Windows exe 图标由 `kirilume-ui/build.rs` 用纯 Rust 把 `assets/icon.ico` 编成 `.res` 资源链接进可执行文件
（不依赖 rc.exe），窗口/任务栏图标则取自 `assets/icon.png`。
中文字体从系统字体加载（Windows 微软雅黑 / Android Noto CJK / Linux Noto CJK / macOS 苹方等）。

数据目录：`%APPDATA%\app.kirilume.launcher`（Windows）/ `~/Library/Application Support/app.kirilume.launcher`（macOS）/
`$XDG_DATA_HOME/app.kirilume.launcher`（Linux）；可用环境变量 `KIRILUME_DATA_DIR` 覆盖。
内含 `launcher.json`（游戏 / 会话 / 设置）与 `covers/`，写入采用「临时文件 + rename」保证原子性。

## 架构

```
eframe 窗口（winit 事件循环 + wgpu 渲染，主线程）
└── LauncherApp（egui 即时模式 UI）
      ├── 游戏库 / 最近游玩 / 设置视图、详情与添加弹窗、toast
      ├── 游戏视图：固定尺寸的宿主视口纹理铺满窗口 + 输入路由（桌面直通 / 移动端触摸手势 +
      │   可选虚拟键盘与虚拟鼠标 + 悬浮工具条 / 设置 / 键位选择 / 输入法条）
      ├── 宿主 UI 模态（提示框 / 输入框 / 游戏内菜单）
      └── engine worker 线程 ── EmbeddedGame（krkr-core）
             ├── boot：StorageManager + VM + startup.tjs + 插件
             ├── tick：定时器 / 过渡 / 音频 / 视频 / GC
             ├── render_rgba：当前窗口贴图 letterbox 进宿主视口（固定尺寸纹理帧）→ 主线程上传
             ├── 模态循环：showModal 时推帧（presenter）+ 泵送排队输入（modal_pump）
             └── HostUi 钩子：阻塞等待 egui 模态应答（通道唤醒）
```

- **引擎内嵌（krkr-core）**：`krkr-core::main::EmbeddedGame` 提供 `boot / boot_with / pointer_* /
  key_* / touch / wheel / set_modifiers / set_active / tick / render_rgba / show_window_menu /
  request_stop / set_presenter / set_modal_pump`，不带自己的 winit 事件循环，供外部 winit 宿主
  驱动。同样的输入逻辑也以 `&mut Vm` 自由函数（`main::embed::pointer_move / key_down / touch /
  ...`）提供，供模态循环里的输入泵复用。原来的 `krkr_core::main::run_game`（独立 winit 窗口 +
  `EventLoop` 复用）仍保留给 `kirilume` CLI。
- **窗口/纹理管理与内嵌模态窗口（`Window.showModal`）**：参照 NimbusVN 合成器思路——呈现
  始终是**固定尺寸的宿主视口纹理**（主窗口画布大小）：`render_viewport_frame` 把当前激活窗口
  （主窗口或模态窗口）的贴图按 `letterbox_transform` 缩放居中绘入宿主画布，输入侧
  `active_window_point` 用同一变换把宿主视口坐标映回激活窗口内的坐标，因此帧尺寸不随窗口
  切换跳动、模态窗口内的按钮坐标精确命中（`render_presented_frame` 用 `present_scale` 双线性缩放）。
  脚本进入嵌套模态循环时由 `EmbeddedGame` 安装的 presenter 持续把模态帧送到 egui 纹理；
  宿主安装的 `modal_pump` 在 `poll_os_modal_input` 里被调用，从启动器命令通道取出指针 /
  键盘 / 手势 / 停止命令并通过 `main::embed` 自由函数直接分派给当前 VM——内嵌模式下游戏的
  模态窗口（如 KAG 的确认框）能正常弹出、交互与关闭。
- **宿主 UI 钩子**：`krkr-core::main::host_ui` 定义 `HostUi` trait（`message_box` / `input_box` /
  `popup_menu`）；`System.inform` / `System.inputString` / `MenuItem.popup` / 游戏内菜单都走它。
  启动器的实现把请求发给主线程的 egui 模态并阻塞等待应答（worker 线程阻塞，不影响 UI 帧循环）。
- **输入路由**：桌面鼠标 / 滚轮 / 键盘直接转发（`Event::Key` 按 Windows VK 编码映射为键盘码、
  `Event::Text` 映射为 `onKeyPress` 字符），F1 呼出游戏内菜单。移动端按原始 `Event::Touch`
  逐指路由（每指在按下时确定归属，直到抬起）：
  - 工具条 / 设置 / 键位选择 / 布局条 / 输入法条等 egui 浮层内的触摸归 UI；
  - 命中虚拟键盘按键的触摸归键盘（`vinput.rs`：按 VK 码发 `KeyDown/KeyUp`，方向盘按方向切换）；
  - 其余触摸在「虚拟鼠标」关闭时交给 `touch_gesture.rs` 的 `TouchGesture`（移植自 NimbusVN
    的共享手势层）：单指轻点（位移 ≤12px）=在触点左键点击、单指拖动=移动鼠标指针（hover，不
    合成点击）、按住 ≥150ms=左键在触点按下（可继续拖动，拖动超过 12px 松手不合成点击）、
    按住 ≥350ms 后再拖动=按住左键拖拽、双指轻点=右键、双指上下滑=滚轮（每 40px 一格，
    手指下滑=滚轮向上 delta -120）、三指=游戏内菜单；坐标统一为宿主画布像素
  - 在「虚拟鼠标」开启时则交给 `gesture.rs` 的触控板手势状态机（`TouchMouse`：单指拖动
    移动光标、轻点 ≤320ms/位移 ≤8pt 在光标处左键点击、长按 ≥500ms 后拖动=按住左键拖拽、
    双指轻点右键、双指上下滑滚轮（每 38pt 一格）、三指按下呼出游戏内菜单；绘制光标 / 拖拽圈 /
    点击光圈 / 提示）；两种手势状态机的按键释放都带 `click` 标志，拖拽松手不会误触发点击
  - 模态接管 / 打开设置 / 失焦 / 退出时自动释放按住的键、鼠标拖拽与触摸；`vpanel.rs` 负责
    悬浮工具条、设置面板、键位选择、布局编辑条与输入法文字条
- **会话结算**：worker 返回即结算（`System.exit` / 退出码 / 启动失败）；`stop` 走
  `initiate_termination`（onCloseQuery → 退出循环）。

## Android

`kirilume-ui` 以 `cdylib` 形式导出 `android_main(app: AndroidApp)`，用 eframe 的
`android-native-activity` 特性在同一 NativeActivity 里运行 eframe（winit + wgpu）。
`android/` 是最小化的 Gradle 工程（仅 `android.app.NativeActivity` + 图标资源，无 Tauri/AndroidX 依赖）：

```bash
cd launcher
export ANDROID_HOME=<SDK> ANDROID_NDK_HOME=<NDK> JAVA_HOME=<JDK17>
node scripts/build-android-lib.mjs        # 交叉编译 → android/app/src/main/jniLibs/arm64-v8a/libkirilume_ui.so
cd android && ./gradlew assembleDebug     # 产物：app/build/outputs/apk/debug/app-debug.apk
adb install -r app/build/outputs/apk/debug/app-debug.apk
adb shell appops set app.kirilume.launcher MANAGE_EXTERNAL_STORAGE allow
```

- **文件访问权限**：首次启动自动请求共享存储读取权限（Android 11+ 打开本应用的「所有文件
  访问」设置页，Android 8–10 弹 `READ_EXTERNAL_STORAGE` 运行时权限框）；未授权时启动器停在
  引导页（可再次发起授权 / 重新检测），授权返回后自动进入游戏库。上面的 `adb shell appops`
  仅用于脚本化安装时跳过手动授权
- **数据目录**：`<内部存储>/files/kirilume-data/`（`launcher.json` + `covers/` +
  `vinput.json` 虚拟控件偏好）
- **横屏游戏**：启动游戏时通过 JNI 调 `setRequestedOrientation(SENSOR_LANDSCAPE)` 把
  NativeActivity 锁到横屏（支持左右翻转，无需重建 Activity）；退出游戏后恢复启动器方向
  （启动前是竖屏则显式回到竖屏，横屏设备则恢复 `UNSPECIFIED`）
- **输入**：默认触摸手势直通游戏；右上角悬浮工具条可开关虚拟鼠标 / 虚拟键盘、打开输入法文字条
  与虚拟按键设置（可隐藏悬浮工具条，在启动器「设置 → 手机虚拟控件」里重新显示或直接开关
  虚拟鼠标 / 虚拟键盘 / 提示 / 重置）；输入框聚焦时自动弹出软键盘；系统返回键在菜单/弹窗中为
  返回/取消，在游戏画面中为停止游戏回到游戏库
- **已验证**（Android 13 / arm64 真机）：
  - 启动器界面：游戏库 / 历史（2 列统计卡、标题截断）/ 设置（输入框与长路径换行）/ 详情与
    添加弹窗（滚动区 + 固定底部按钮，窄屏不溢出，「关闭」按钮生效）逐页截图确认无溢出
  - 输入模式：默认触摸手势（轻点=左键且命中触点坐标、拖动=仅移动指针不点击、长按后拖动=按住
    左键拖拽 `dragDx=40` 且松手不点击、按住 280ms 松手=在触点左键点击）；工具条开关虚拟鼠标
    （光标居中、点击在光标处、拖动移光标、长按拖动按住左键、提示随收起隐藏）与虚拟键盘（方向盘 /
    ABXY / 菜单 / 跳过，按键优先于鼠标）；键位映射（Y→Enter 生效）、添加按键、调整布局（拖动 /
    缩放 / 删除）、输入法文字条（输入 abc 游戏收到 `presses=abc`）、偏好写入 `vinput.json`
  - 菜单与设置：F1 呼出的游戏菜单在横屏下加高（`screen_h - 96` 列表高度、紧凑行距）并支持子菜单
    逐级进入与回调；启动器「设置 → 手机虚拟控件」可隐藏/恢复悬浮工具条及虚拟鼠标/键盘/提示开关
    （隐藏后仅保留游戏画面，F1/三指菜单仍可用，回到系统设置重新开启后工具条恢复）
  - 模态与横屏：`Window.showModal()` 模态窗口按宿主视口 letterbox 呈现，点击模态内按钮外区域
    记录到窗口坐标 (253,101) 不关闭、点击 OK 按钮中心命中窗口坐标 (119,139) 关闭 → 主窗口继续并
    弹出 `System.inform` 提示框；启动即锁横屏且退出恢复竖屏；横屏输入框软键盘与提示框；
    提示框→输入框→游戏内菜单→退出并结算会话；真实 KAG3 游戏横屏渲染画布（「こんにちは。」）、
    真实 KAG `Window.menu` 多级菜单（含禁用项）、返回键关闭菜单/停止游戏
  - 多指手势（双指右键/滚轮、三指菜单）与键盘多键同时按下由状态机单测覆盖
    （`adb input` 无法注入多点触控）
  - 存档路径：KAG3/KAGEX 在 `System.dataPath` 不含 `:`（Android 无盘符）时会把它接到
    `System.exePath` 后面，形成 `<base>//<base>savedata/` 双前缀；`strip_base` 现循环剥离
    基目录（含/不含前导 `/`）并折叠重复分隔符，真机《爱上火车》读档「继续上次游戏进度」正常、
    存档写入真实 `savedata/` 且不再生成嵌套 `storage/` 目录（`krkr-core` 含 2 项回归单测）
- `vendor/android-activity` 为修补版：生命周期 / 窗口回调不再阻塞 Java UI 线程
  （引擎线程可能正阻塞在宿主对话框 / 启动脚本里，避免 ANR）

## iOS

`kirilume-ui` 的桌面入口（`main`）直接编成 `aarch64-apple-ios` 可执行文件：winit 在 iOS 上调用
`UIApplicationMain` 建立窗口，eframe 走 wgpu（Metal）。需要 macOS + Xcode 命令行工具（iPhoneOS SDK）
与 Rust 目标 `aarch64-apple-ios`：

```bash
rustup target add aarch64-apple-ios
./scripts/build-ios-app.sh ../kirilume-ios-arm64.ipa   # 在 launcher 目录下执行
```

- 启动器在 iOS 上复用移动端触摸路径（虚拟鼠标 / 虚拟键盘 / 三指菜单与 Android 相同）；数据目录为
  `<沙盒>/Library/Application Support/app.kirilume.launcher`，游戏放到 `<沙盒>/Documents` 即可扫描
  （Info.plist 开启 `UIFileSharingEnabled` / `LSSupportsOpeningDocumentsInPlace`，可在「文件」App
  或 Finder 中拷入，默认扫描路径就是该目录）
- 中文字体使用内置 `DroidSansFallback`（与 wasm 相同），不依赖系统字体路径
- 产物 `Kirilume.app` 以 ad-hoc 签名（`codesign --sign -`）打包成 IPA，未使用 Apple 开发者证书：
  真机安装需用你自己的 Apple ID / 证书通过 AltStore、Sideloadly 等工具重签；CI 不需要任何 Apple 账号
- 暂未打包 FFmpeg 动态库（iOS 不允许加载签名外的动态库），影片回退到内置 Rust MP4/H.264/AAC 后端

## 目录结构

```
launcher/
├── kirilume-ui/            # 唯一的 crate：egui + eframe 启动器 + 游戏库核心（lib + bin，Android 为 cdylib）
│   ├── build.rs            # Windows：把 assets/icon.ico 编成 .res 链入 exe
│   ├── assets/             # icon.ico / icon.png（exe 图标与窗口图标）
│   ├── src/
│   │   ├── main.rs / lib.rs    # 桌面入口；Android android_main；横屏方向切换（JNI）
│   │   ├── app.rs              # LauncherApp：视图、卡片、详情/添加弹窗、游戏视图与输入转发
│   │   ├── touch_gesture.rs    # 触摸模式手势（tap / hover / 长按 / 右键 / 滚轮 / 三指菜单）
│   │   ├── gesture.rs          # 虚拟鼠标（触控板手势状态机 + 光标/提示绘制）
│   │   ├── vinput.rs           # 虚拟键盘模型：键位目录、默认键位、偏好、命中测试、键盘绘制
│   │   ├── vpanel.rs           # 虚拟控件 egui 浮层：工具条 / 设置 / 键位选择 / 布局条 / 输入法条
│   │   ├── engine.rs           # worker 线程 + 帧/宿主 UI/命令桥接 + 模态输入泵
│   │   ├── host_ui.rs          # egui 模态：提示框 / 输入框 / 游戏内菜单
│   │   ├── theme.rs            # 深夜配色与系统 CJK 字体加载
│   │   └── core/               # 游戏库核心（原 launcher-core 合并而来）
│   │       ├── engine.rs       # EngineDetector 注册表 + KrkrDetector（XP3 探测）
│   │       ├── xp3.rs          # XP3 索引扫描（找含 startup.tjs 的主包）
│   │       ├── store.rs        # 游戏库 / 扫描 / 封面 / 会话 / 设置 / JSON 持久化
│   │       └── model.rs / error.rs
│   ├── tests/core.rs           # 探测、扫描、时长、崩溃回收、封面、手动覆盖等 9 项单测
│   └── (单元测试：手势 20 项 + 虚拟键盘 7 项 + 触摸手势 12 项，共 39 项)
├── android/                # 最小 Gradle 工程（NativeActivity + 图标资源）
├── ios/Info.plist          # iOS 应用清单（文件共享、图标、最低 iOS 15）
├── scripts/build-android-lib.mjs # 交叉编译 kirilume-ui → jniLibs/arm64-v8a/libkirilume_ui.so
├── scripts/build-ios-app.sh      # 交叉编译 kirilume-ui → Kirilume.app → ad-hoc 签名 IPA
├── vendor/android-activity/    # 修补版 android-activity（仅 Android 目标使用）
├── .cargo/config.toml          # 仅 launcher workspace 生效的 crates 镜像（可删）
└── Cargo.toml                  # 独立 workspace：仅 kirilume-ui（附 android-activity 补丁）
```

> 网络提示：本机直连 crates.io 会卡住，`launcher/.cargo/config.toml` 把 crates 源指向了镜像；
> 网络正常时删掉该文件即可。

## 接入新引擎

1. 在 `kirilume-ui/src/core/engine.rs` 实现 `EngineDetector`（`id` / `display_name` / `probe_dir` /
   `probe_file`），在 `EngineRegistry::with_builtin()` 里 `register`
2. 在 `kirilume-ui/src/engine.rs` 的 worker 里按 `game.effective_engine()` 分派启动方式
3. 前端无需改动：引擎徽标、详情页引擎下拉、设置页信息都来自注册表

探测顺序按注册顺序进行。

## 许可

MIT
