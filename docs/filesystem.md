# 文件系统与归档

`krkr-core::filesystem` 对齐原版 `core/archive` 与 `tjsNativeStorages.cpp` 的可见行为：
散文件 + XP3 归档 + 自动路径（auto path）+ 虚拟介质（`lzfs://`、`var://`、`psb://`）+ 过滤钩子。

## StorageManager

`filesystem/storage.rs`。打开游戏时 `StorageManager::open(path)`：

- `path` 是目录：以该目录为 `base_dir`；自动挂载主归档——优先 `data.xp3`，否则经 `Vfs::list_dir` 找包含 `startup.tjs` 的非 patch `*.xp3`（`pick_main_archive`；主包不一定叫 data.xp3，如 `main.xp3`、`启动游戏.xp3`）。
- `path` 是 `.xp3` 文件：`base_dir` 为其父目录，并挂载该归档。

关键路径字段（对应脚本侧 `System.*`）：

| 字段 | 含义 |
|---|---|
| `base_dir_str` | `System.exePath`（结尾带 `/`） |
| `project_data_str` | `System.exeName`（打开的 XP3 或目录） |
| `save_dir_str` | `System.dataPath`，默认 `<base>savedata/` |

### 名称归一化

`strip_base` 去掉 `./`、前导 `/`，**循环剥离** `base_dir` 前缀（含不带前导 `/` 的形式）并折叠重复分隔符。
这是为了兼容 KAG3/KAGEX 在 `System.dataPath` 不含盘符（Android/Linux）时把 `exePath` 拼到
`dataPath` 前面形成 `<base>//<base>savedata/` 双前缀的行为；有回归测试（`strip_base_handles_doubled_base_prefix`）。

### 解析顺序（`StorageManager::resolve`）

1. 虚拟介质前缀：`lzfs://` 剥掉前缀后递归解析（读取时透明解 LZ4 帧）；`psb://<file>/<key>` 查 PSB 资源 chunk。
2. Windows 绝对路径（`X:` 开头）且文件存在。
3. 显式归档成员名 `<archive>><member>`（`Storages.getPlacedPath` 返回的形式）。
4. `auto_paths` **逆序**（后添加的优先级更高，对齐 `TVPAddAutoPath`）：
   - 目录项：`<prefix><rel>` 先查本地目录再查已挂载归档；
   - 归档项：`<archive>>` 整包查找；
   - 归档前缀项：`<archive>><prefix>/` 下查找（先 `prefix+rel`，再退化为 `prefix+basename`）。
5. 基础目录本地文件；6. 任意已挂载归档中的 `rel`。

命中失败的结果会记入有界缓存（`resolve_misses`，上限 8192），避免可选图片反复全路径扫描。

### 自动路径

`add_auto_path(path)`（`Storages.addAutoPath`）：

- 普通目录：`"sound/"`、`"./"` 等，按原版语义去重（保留首次位置，使 `patch.xp3` 覆盖后续重复添加的目录）；
- 归档：`"patch.xp3>"` 整包，或 `"patch.xp3>dir/"` 带归档内前缀；归档不存在时自动挂载。
- 目录项不要求添加时存在；`local_dir_cache` 缓存本目录存在性。

`remove_auto_path` 对应移除。

### 读写与编码

- `Storages` 脚本 API（`classes/system.rs`）→ `main/plugin.rs` 的 `storage_*_vm` → `StorageManager`。
- 文本解码（`decode_text` / `decode_text_file`）：先看 BOM（UTF-16LE/BE、UTF-8），再尝试合法 UTF-8，
  否则按项目文本编码（默认 `Shift_JIS`，可被 `Storages.setTextEncoding` 改写）。
- 文本/二进制流模式：`z[N]` zlib 压缩流、`oN` 偏移读写等（`encode_text_stream` / `read_text_mode` /
  `read_bin_mode` / `write_bin_file`）。
- 写入先落本地文件（`savedata/` 等）；`Storages.delete/move` 有对应 `delete_local` / `move_local`。

### 插件扩展槽

`StorageManager` 持有插件注册的解码器与格式：

- 归档格式 `ArchiveFormat` / `ArchiveBackend`（`kirikiroid2` 注册了 TAR/ZIP，读写路径一致按 basename 找）；
- 图片解码器 `ImageDecoder`、音频解码器 `AudioDecoder`；
- XP3 过滤钩子 `set_xp3_filter_hook`（`xp3filter` 插件在 `xp3filter.tjs` 的隔离 VM 里注册）。

## XP3 容器

`filesystem/archive/mod.rs`，对齐 `core/archive/XP3Archive.cpp`：

- 11 字节魔术头 `XP3\r\n \n\x1a\x8b\x67\x01`；
- 链式索引块（原始或 zlib 压缩），chunk 类型 `File` / `info` / `segm` / `adlr`；
- 存储名 UTF-16LE，每个分段按原始或 zlib 解压；
- 提供 `Xp3Archive::open / open_file / entries / find / read / read_entry / read_entry_filtered`
  以及零拷贝视图 `Xp3View`（用于已经解码的字节流，`legacy.rs` 的 TJS2100 字节码也可从 XP3 直接读）；
- `normalize_in_archive_name`：ASCII 小写、反斜杠转 `/`、折叠重复 `/`。

## 虚拟存储介质

| 介质 | 实现 | 说明 |
|---|---|---|
| `lzfs://` | `lzfs` 插件 + `filesystem/lz4.rs` | 透明解 LZ4 帧 |
| `var://` | `varfile` 插件 | 名称映射到 TJS 全局对象成员（`var://./path/to/value`），数组按数字下标访问；只有 Octet 视为文件 |
| `psb://` | `filesystem/psbfile.rs` + `psbfile` 插件 | 访问 PSB 内的资源 chunk；`PSBFile` 原生类暴露 `root` 值树（PSB 解析在 `emote::psb`） |

## 过滤钩子

`filesystem/xp3filter.rs` 定义 `Xp3FilterHook` 与 `Xp3ExtractionFilterInfo`（chunk 偏移、可变缓冲、
`adlr` 哈希、归一化文件名的结构体及回调）。`krkr-plugin::xp3filter` 在项目目录存在 `xp3filter.tjs` 时，
在独立 `tjs2::Vm` 中执行脚本（暴露 `Debug`、`System`、`Storages` 与 `CBinaryAccessor` 缓冲对象），
脚本通过 `Storages.setXP3ArchiveExtractionFilter` 注册解包过滤器；归档读取时逐 chunk 调用。

## 独立可执行示例

用来检查 XP3 内容（在 `crates/krkr-core/examples/`，用法见 [cli-and-env.md](cli-and-env.md)）：

| 示例 | 作用 |
|---|---|
| `xplist <xp3> [filter]` | 列出条目并统计 `.tjs` / 已编译 `TJS2` 字节码数量 |
| `xpget <xp3> <name> <out>` | 取出单个条目 |
| `dump <xp3> <name> [from] [to]` | 查看条目文本（按行范围） |
| `xpstrings <xp3> <needle>` | 在已编译 TJS2 字节码的 UTF-16LE 字符串池里搜索 |
| `rgba2png <raw> <out> <w> <h>` | 把裸 RGBA 帧转成 PNG（配合 `KRKR_RS_SHOT` / capture 验证） |

其他相关：`krkr-core` 提供保底内嵌字体 `resources/DroidSansFallback.ttf`；
`System`/`Storages` 原生类实现在 `classes/system.rs`。
