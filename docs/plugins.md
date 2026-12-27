# 插件系统

原版 Kirikiri 的内部插件是 DLL（`Plugins.link("extrans.dll")` 加载）。本工程**不加载任何原生库**：
每个插件是一个 Rust 模块，导出静态 [`PluginDef`](../crates/krkr-core/src/main/plugin.rs)，启动时注册到全局注册表，
之后按原版语义完成链接/卸载。

## 机制

- `PluginDef { name, register, unregister }`：`name` 是原版模块名（存盘文件名，如 `extrans.dll`），
  匹配时按 `normalize_plugin_name` 归一化（取 basename、转小写）。
- `PluginContext` 是注册期唯一入口，记录注册的每一项资源，供回滚/卸载：

  | 方法 | 对应原版能力 |
  |---|---|
  | `register_native_class` / `register_nested_native_class` | 注册原生类 / 嵌套类（`TJS_BEGIN_NATIVE_CLASS`） |
  | `register_global` / `replace_global_class` | 全局变量 / 替换全局类（如 `KAGParserEx` 的构造替换） |
  | `attach_native_members` | 给已有类（如 `Layer`、`Window`、`Scripts`）附加成员（`NCB_ATTACH_*`） |
  | `register_transition_provider` | 转场提供者（`TVPAddTransHandlerProvider`），重名报错 |
  | `register_storage_media` | 虚拟存储介质（`lzfs://`、`var://`、`psb://`） |
  | `register_archive_format` | 归档格式（TAR / ZIP） |
  | `register_image_decoder` / `register_audio_decoder` | 图片 / 音频解码器（`TVPRegisterGraphicLoadingHandler` 等） |
  | `register_xp3_filter_hook` | XP3 数据过滤 |
  | `host()` | 共享的 `HostHandle`（`Storages`、字体、presenter 等） |

- `Plugins.link(name)`（`link_plugin`）：调用 `register`；中途出错按逆序回滚已注册资源并抛出异常。
- `Plugins.unlink(name)`（`unload_plugin`）：调用 `PluginDef::unregister` 钩子并逆序移除资源。
- 同名能力（转场提供者、类、全局）重复注册会抛错（对齐原版 `already registerd` 检查）。

### 新增插件

1. 在 `crates/krkr-plugin/src/` 新建模块（文件或目录），写：

   ```rust
   pub static PLUGIN: krkr_core::main::PluginDef = krkr_core::main::PluginDef {
       name: "myplugin.dll",
       register,
       unregister: None,
   };

   fn register(ctx: &mut PluginContext<'_>) -> Result<(), TjsThrow> {
       ctx.register_native_class(&MY_CLASS)?;
       Ok(())
   }
   ```

2. 在 [`crates/krkr-plugin/src/lib.rs`](../crates/krkr-plugin/src/lib.rs) 的 `register_plugins()` 里
   `krkr_core::main::register_plugin(&myplugin::PLUGIN);`。
3. 脚本侧 `Plugins.link("myplugin.dll")` 即可激活。需要引擎启动前就链接的插件（如 `xp3filter.dll`
   这类影响读档/归档的模块）要加入 `krkr-core/src/main/plugin.rs` 的 `INTERNAL_PLUGINS` 列表。
   不需要在启动器/CLI 里做任何改动：`krkr-app` 与启动器都调 `krkr_plugin::register_plugins()`。

## 已移植插件

模块在 `crates/krkr-plugin/src/<module>`。一个模块可导出多个 `PluginDef`（同一 DLL 的变体）。

| 模块 | 原版 DLL | 内容（脚本侧对象） |
|---|---|---|
| `extrans` | `extrans.dll` | 转场：`wave`、`mosaic`、`turn`、`rotatezoom`、`rotatevanish`、`rotateswap`、`ripple` |
| `extnagano` | `extNagano.dll` | 转场：`3duniversal`、`blurfade`、`scanline`、`zoomfade`、`rgbfade`、`spin`、`flutter`、`book`、`imagewipe`、`honeyturn`、`morphing`、`multiripple` |
| `kirikiroid2` | `kirikiroid2.dll` | `_str_ord` 全局；TAR / ZIP 归档格式 |
| `csvparser` | `csvParser.dll` | `CSVParser` |
| `layerex_btoa` | `layerExBTOA.dll` | `Layer` 的 alpha/BTOA 缓冲辅助 |
| `layerex_image` | `layerExImage.dll` | `Layer.light/colorize/modulate/noise/generateWhiteNoise` |
| `layerex_movie` | `layerExMovie.dll` | `Layer.openMovie/startMovie/stopMovie/isPlayingMovie` |
| `layerexdraw` | `layerExDraw.dll` | `Layer` 矢量绘制 API + `GdiPlus` 命名空间（tiny-skia + ab_glyph） |
| `layerex_areaaverage` | `layerExAreaAverage.dll` | `Layer.stretchCopyAA`（12 位定点区域平均缩小） |
| `shrinkcopy` | `shrinkCopy.dll` | `Layer.shrinkCopy` / `shrinkCopyFast` |
| `layer_stw_copy` | `layerStwCopy.dll` | `Layer.stitchWrappedCopy`（跨边界卷绕拷贝） |
| `perspective` | `perspective.dll` | `Layer.perspectiveCopy`（透视变换与 alpha 混合） |
| `savestruct` | `saveStruct.dll` | `Array.save2/saveStruct2/toStructString`、`Dictionary.saveStruct2/toStructString` |
| `scriptsex` | `scriptsEx.dll` | `Scripts` 额外静态辅助 |
| `windowex` | `windowEx.dll` | `Window`/`MenuItem`/`Pad`/`System`/`Scripts`/`Debug.console` 额外成员（矩形查询、`WM_*` 通知编号等） |
| `textrender` | `textrender.dll` | `TextRenderBase` 文本排版引擎（KAGEX `TextRender.tjs`） |
| `emoteplayer` | `emoteplayer.dll` / `motionplayer.dll` / `motionplayer_nod3d.dll` | `Motion` 命名空间：`ResourceManager`、`EmotePlayer`、`Player`、`SeparateLayerAdaptor`、`D3DAdaptor`（核心运行时在 `emote` crate） |
| `drawdevice_d3d` | `drawdeviceD3D.dll` / `drawdeviceD3DZ.dll` | `DrawDeviceD3D`/`D3D`、`D3DLayer`/`D3DImage`/`D3DPicture`、`D3DEmotePlayer`；wgpu 管线 + CPU 回退 |
| `drawdevice_d2d` | `DrawDeviceD2D.dll` / `DrawDeviceD2Dm.dll` | `DrawDeviceD2D`、`Layer.viewState`（ZoomView 多管理器视图状态） |
| `packinone` | `PackinOne.dll` / `layerExRaster.dll` | `Scripts.loadDataPack/saveDataPack`、`Storages.saveOctet/loadOctet`、`SliceLayer.SliceLoader`、`Layer.copyRaster` |
| `alphamovie` | `AlphaMovie.dll` | `AlphaMovie`（`.amv` 解码：JPEG 类 YUV420 块 + zlib alpha 或 YUVA420P） |
| `psbfile` | `psbfile.dll` | `PSBFile`（`psb://` 介质实现在 `krkr-core`） |
| `kagparser_ex` | `KAGParserEx.dll` / `KAGParserExb.dll` | `KAGParserEx` / `KAGParserExb`（独立实现的解析器与扩展） |
| `kagparser_ext` | `ExtKAGParser.dll` | `ExtKAGParser`（while/局部变量/数值宏参数/多行标签等） |
| `addfont` | `addFont.dll` | `System.addFont` |
| `getabout` | `getAbout.dll` | `System.getAboutString` |
| `getsample` | `getSample.dll` | `WaveSoundBuffer.getSample`、`WaveSoundBufferAdd`、`setDefaultCounts/Aheads` |
| `gfxeffect` | `gfxEffect.dll` | 脚本类 `gfxFire` |
| `fftgraph` | `fftgraph.dll` | `drawFFTGraph` 占位函数 |
| `dirlist` | `dirlist.dll` | `getDirList(dir)` |
| `expat` | `expat.dll` | 空初始化（对齐原版） |
| `json` | `json.dll` | `Scripts.evalJSON` / `evalJSONStorage` / `saveJSON` / `toJSONString` |
| `fstat` | `fstat.dll` | `Storages` 文件属性辅助、`TemporaryFiles`、`FILE_ATTRIBUTE_*` |
| `util_generic` | `util_generic.dll` | `Digest.sha256`（按 UTF-16LE 哈希）、`tpdmLittleEndian` / `tpdmBigEndian` |
| `lzfs` | `lzfs.dll` | `lzfs://` 存储介质（透明解 LZ4 帧） |
| `varfile` | `varfile.dll` | `var://` 存储介质（映射到全局对象成员） |
| `xp3filter` | `xp3filter.dll` | 读取工程目录 `xp3filter.tjs`，在隔离 VM 里注册解包过滤器（`Storages.setXP3ArchiveExtractionFilter`） |
| `win32dialog` | `win32dialog.dll` | `WIN32Dialog` 兼容类（消息框/取色/自定义对话框表单，走平台提示代替 Win32 子窗口） |
| `autotest` | `autotest.dll` | `AutoTest` 自动化桥（`capture`/`write`/`pump`/`click`/`moveTo`/`mouseDown`/`keyDown`/`tapKey`/`type`/`wheel`/`quit`…） |

## 核心内建（不属于插件）

以下在原版属于引擎核心，这里同样直接内建在 `krkr-core`：

- 默认转场提供者：`crossfade`、`universal`、`scroll`（`render/transitions.rs`）
- 原生类：`System`、`Debug`、`Storages`、`Scripts`、`Plugins`、`Console`、`Controller`、`Clipboard`、`Pad`、
  `Layer`、`Window`、`BasicDrawDevice`、`Bitmap`、`Rect`、`ImageFunction`、`Font`、`MenuItem`、`Timer`、`AsyncTrigger`、
  `KAGParser`、`WaveSoundBuffer`、`WaveFlags`、`PhaseVocoder`、`CDDASoundBuffer`、`MIDISoundBuffer`、
  `VideoOverlay`、`BitmapLayerTreeOwner`（`crates/krkr-core/src/classes/`）

## 测试

`crates/krkr-plugin/tests/`：

- `plugin.rs`：链接/回滚/卸载语义
- `transitions.rs`：extrans / extNagano 转场与默认转场
- `new_plugins.rs`：插件行为回归
