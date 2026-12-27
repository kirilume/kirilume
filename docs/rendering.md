# 渲染与媒体

## 帧的生成与呈现

默认路径（`KRKR_RS_RENDER` 未指定或非 `software`）：

```
Layer 像素（RGBA8，straight alpha，软件的 LayerState::pixels 为准）
  → 图层树合成（软件 SIMD，或 wgpu_layers 的 GPU 合成）
  → 当前激活窗口 RGBA 帧
  → GpuPresenter 上传纹理 → wgpu 缩放/letterbox → 窗口表面
```

- **软件合成**（`render/layer_blend.rs`）：Photoshop 式混合模式（`ps_blend` 等，对齐 `lt*` 操作码）、
  伸缩/仿射/最近邻/双线性采样。`render/simd/` 提供 AVX2（8 像素/向量）与 NEON（4 像素/向量）行内核，
  运行时按 CPU 能力选择，标量路径兜底；语义对齐 `tvpgl_avx2.cpp` / `tvpgl_neon.cpp`。
- **转场**（`render/transitions.rs` + 插件）：默认提供者 `crossfade` / `universal` / `scroll`；
  插件提供者见 [plugins.md](plugins.md)（`extrans`、`extnagano`），规则图像读取、`TransitionProvider` /
  `TransitionHandler` 帧回调（`process(frame)`，可读写两条源/目标像素与进度）。
- **GPU 呈现**（`render/gpu_present.rs`）：把设计分辨率的 RGBA 帧上传到共享 `WgpuHost` 的纹理，
  以与 GPU DrawDevice 相同的 letterbox/双线性路径呈现；每进程只有一套 wgpu 设备与表面。
- **GPU 图层合成**（`render/wgpu_layers.rs`）：核心 `Layer` 像素仍是权威数据；未变化的位图按
  `pixel_version` 缓存为 GPU 纹理，可见窗口树用单四边形管线合成。遇到不支持的树（转场、特殊混合等）
  回退软件合成。`KRKR_RS_GPULAYERS=0` 可关闭。
- **回退**：`KRKR_RS_RENDER=software`（或 `sw`/`0`/`off`）强制所有渲染走软件路径。

## DrawDevice 插件

- **`DrawDeviceD3D`**（`krkr-plugin/src/drawdevice_d3d`）：脚本侧 `DrawDeviceD3D`/`D3D`、
  `D3DLayer`/`D3DImage`/`D3DPicture`、`D3DEmotePlayer`。两条共享脚本语义的路径：
  - `gpu`（默认）：wgpu 管线绘制 D3D 图层图片、LayerManager 页面与 E-mote 网格，对齐
    `iTVPRenderBackend` GPU 路径；
  - CPU 软件合成回退：`gpu.rs` 中的软件网格光栅 + 合成（`KRKR_RS_RENDER=software` 或 wgpu 不可用时）。
  - `Motion.D3DAdaptor` 支持离屏绘制与 `captureCanvas` 回读。
- **`DrawDeviceD2D`**（`drawdevice_d2d.rs`）：`DrawDeviceD2D` 与 `Layer.viewState` 多管理器视图状态
  （ZoomView 使用）；视图矩形映射、主管理器 alpha 保持合成与 GPU 绘制计划。

## E-mote（`crates/emote`）

原版 `engine/common/emote` 的共享核心，**纯安全 Rust、零依赖**：

| 模块 | 职责 |
|---|---|
| `psb.rs` / `file.rs` | PSB 容器解析（MDF 压缩或原始）、PSBFile 数据树、图标/纹理/动作资源 |
| `geometry.rs` / `math.rs` | 网格几何与数学 |
| `physics.rs` | 物理（头发/衣物摆动） |
| `render.rs` / `bc7.rs` | 网格与纹理数据生成、BC7 解码 |
| `runtime.rs` | `EmoteEngine` 运行时状态机（动作、时间线、变量、相机、遮罩） |

`krkr-core` 用 `emote::psb` 实现 `psb://` 介质与 `PSBFile` 类；`krkr-plugin::emoteplayer` 实现
`Motion` 命名空间脚本语义；`render/mesh.rs` 提供软件网格光栅器（`DrawMesh` 语义，NDC 坐标、
16.16/32.32 定点步进），`drawdevice_d3d` 的 GPU 路径用它生成的数据上传 wgpu 绘制。

## 图片

`media/image/mod.rs`：按魔数嗅探，解码为 RGBA8：

- PNG（调色板/低位深/tRNS 展开）、JPEG、BMP；
- **TLG5 / TLG6**（kirikiri 原生无损格式，`image/tlg.rs`，无依赖安全实现）；
- 插件解码器钩子 `ImageDecoder`（`StorageManager` 持有，匹配时优先处理）。

## 字体

`media/font/`：`ab_glyph` + `ttf-parser` 装载字形，支持 TTF/TTC/OTF 等字体面；
默认加载内嵌 `DroidSansFallback.ttf` 与系统字体（Windows 微软雅黑等），`addFont` 插件可追加；
`prerender.rs` 缓存光栅化字形，`system.rs` 提供系统字体查找；字形度量有 advance 快路径与缺失缓存。

## 音频

- 解码（`media/audio/`）：RIFF WAVE、TCWF（`tcwf.rs`）、Ogg Opus（`opus-pure`）、
  Symphonia（MP3/Vorbis/FLAC/OGG/AAC/PCM，`symphonia_decode.rs`）；插件解码器钩子 `AudioDecoder`。
- 混音与输出（`media/audio_engine.rs`，`cpal`）：`WaveSoundBuffer` / `CDDASoundBuffer` / `MIDISoundBuffer`
  的播放列表、时钟（`Timer`/`AsyncTrigger` 驱动）、音量/平移、`PhaseVocoder` 变速。
  `KRKR_RS_SILENT` 时不出声（offscreen/AutoTest 默认静音）。

## 视频与 Movie 子系统

- `media/video.rs`：MP4（ISO BMFF）解复用 + 纯 Rust H.264 解码（`rust_h264`，含 B 帧重排），
  供 `VideoOverlay` 使用；
- `media/movie.rs`：可替换的 demuxer/decoder 后端注册表（按优先级），与参考 `TVPMovieBackend` 对应；
  文件/流提供、`LayerExMovie` 与 `AlphaMovie` 均通过它取帧；
- `media/ffmpeg_backend.rs`：Windows 上运行时动态加载 `ffmpeg.dll`（构建时由
  `scripts/ffmpeg_build.rs` 复制到输出目录，`KRKR_FFMPEG_DLL` 可指定路径），补足纯 Rust 后端不支持的编解码器；
- `VideoOverlay`（`classes/video.rs`）：视频叠加层与 `DrawDeviceD3D` 合成路径（离屏视频等）。

## 相关环境变量

见 [cli-and-env.md](cli-and-env.md)：`KRKR_RS_RENDER`、`KRKR_RS_GPULAYERS`、`KRKR_RS_GPU_PRESENT`、
`KRKR_RS_SILENT`、`KRKR_RS_DEBUG_EMOTE`。
