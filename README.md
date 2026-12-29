# DNA+

DNA+ 是 Android 镜像工具 `dna`（tao1996/dna-tools）与 payload 解包工具（tao1996/DNA_Android）的纯 Rust 重写版本。

DNA+ 不通过 FFI 调用原始 C/C++ 代码，所有核心逻辑均使用 Rust 重新实现，目标是在保持与原工具命令行兼容的同时，提供更安全、更易维护、跨平台的 Android 镜像处理能力。

## 功能概览

DNA+ 可用于处理 Android 构建与刷机过程中常见的镜像与文件格式，包括：

- ext4、EROFS、F2FS 镜像的合成、分解与调整大小
- `super` 分区镜像（LP metadata）的分解与合成
- Android sparse 镜像与 raw 镜像之间的转换
- `boot` / `vendor_boot` 镜像的解包与重打包
- OTA 场景中 `transfer.list` + `new.dat` 的还原
- `payload.bin` 解包
- ZIP 解压、文件类型识别、目录大小统计、`fs_config` 修补
- zstd 等压缩格式的压缩与解压
- 按工程目录批量打包 EROFS 分区（`packproj`）、由各分区镜像合成 `super`（`mksuper`）、打印 LP 元数据（`lpdump`）

## 架构

本仓库是一个 Cargo workspace（`resolver = "2"`，Rust stable 1.80+，edition 2021），包含四个 crate：

| Crate | 类型 | 说明 |
| --- | --- | --- |
| `crates/dna-core` | 库（`dna_core`） | 全部核心逻辑：镜像格式读写、文件系统实现、压缩/解压、LP、bootimg、EROFS、ext4、F2FS、sparse、sdat2img、payload 等。无 FFI（JNI 除外），不负责命令行打印。 |
| `crates/dna-cli` | 可执行文件（`dna`） | 命令行入口。手写参数解析以模拟原工具的 getopt 行为，子命令分发与输出打印均在此层。 |
| `crates/dna-jni` | 动态库（`dna_jni`，cdylib） | JNI 封装，使用 `jni = "0.21"`，供 Android 应用通过 JNI 调用 `dna-core`。这是仓库中唯一使用 `unsafe` 的部分。 |
| `crates/dna-desktop` | 可执行文件（`dna-plus`） | 桌面应用（Phase 1 骨架）。Slint UI（`.slint` 文件）+ `rfd` 文件选择器，后台线程调用 `dna-core` 并实时回传日志/进度；非 UI 的任务运行器位于 `src/job.rs` 并带单元测试。 |

目录结构如下：

~~~text
.
├── Cargo.toml
├── LICENSE
├── README.md
├── crates
│   ├── dna-core      # 核心逻辑（纯 Rust）
│   ├── dna-cli       # 命令行工具 `dna`
│   ├── dna-jni       # Android JNI 绑定
│   └── dna-desktop   # 桌面应用 `dna-plus`（Slint）
└── docs
    └── AGENT_LOG.md
~~~

Release 构建默认开启优化：`opt-level = 3`、`lto = true`、`codegen-units = 1`、`strip = true`。

### 纯 Rust 实现

DNA+ 的核心逻辑全部使用 Rust 实现，不通过 FFI 调用原始 dna 的 C/C++ 代码。zstd 解码使用纯 Rust 的 `ruzstd` crate，编码使用纯 Rust 的 `zstd-native` crate（libzstd 1.6.0 的 Rust 移植，无依赖、无 C 代码；不再依赖 C 版 libzstd / `zstd-sys`）。

`dna zstd` 的级别 `1..=22` 会原样传给 `zstd-native`，各级别真实生效（默认级别 3，`compress` 的 zstd 格式仍用级别 19，erofs zstd 默认级别 3）；`-T`/`--threads`（含 `-T0`）会启用多线程压缩。输出与原来的 C 编码器逐字节一致。

## 子命令

运行 `dna --help` 或 `dna -h` 可查看全部命令；`dna --version` / `dna -v` 显示版本。

| 命令 | 说明 | 一行用法 |
| --- | --- | --- |
| `zstd` | zstd 压缩/解压（纯 Rust；支持级别 1-22 与多线程） | `dna zstd [-d] [-#] [-T#] <file>...` |
| `unzip` | 解压 ZIP | `dna unzip <archive.zip> [target_dir]` |
| `gettype` | 读取文件格式 | `dna gettype <file>` |
| `getsize` | 读取目录大小 | `dna getsize <dir>` |
| `fspatch` | 修补 fs_config | `dna fspatch <dir> <fs_config> <file_contexts>` |
| `extract` | 分解镜像 | `dna extract <image> [out_dir]` |
| `repack_boot` | 合成 boot / vendor_boot | `dna repack_boot <dir> <out.img>` |
| `sdat2img` | 还原 new.dat / new.dat.br | `dna sdat2img <transfer.list> <new.dat> [out.img]` |
| `mke2fs` | 合成 ext4 | `dna mke2fs <dir> <out.img> [size]` |
| `resize2fs` | 调整 ext4 大小 | `dna resize2fs [-M] <image> [size]` |
| `mkerofs` | 合成 erofs | `dna mkerofs <dir> <out.img>` |
| `lpunpack` | 分解 super | `dna lpunpack <super.img> [out_dir]` |
| `lpmake` | 合成 super | `dna lpmake <options...> <out.img>` |
| `img2simg` | raw 转 sparse | `dna img2simg <raw.img> <sparse.img>` |
| `simg2img` | sparse 转 raw | `dna simg2img <sparse.img> <raw.img>` |
| `payload` | 解包 payload.bin | `dna payload <payload.bin> [out_dir]` |
| `packproj` | 按工程目录批量打包 EROFS 分区 | `dna packproj <proj_dir> [--out <dir>] [-z lz4hc,9] [-C 65536] [-T 1230768000] [--no-backup] [part...]` |
| `mksuper` | 由各分区镜像合成 super | `dna mksuper <img_dir> [-o <out>] [--size 13421772800] [--group qti_dynamic_partitions] [--parts "odm product system system_dlkm system_ext vendor vendor_dlkm"] [--readonly] [--sparse] [--backup]` |
| `lpdump` | 打印 super 的 LP 元数据 | `dna lpdump <super.img>` |

其中 `resize2fs -M` 表示将 ext4 镜像缩小至最小可用大小。

`packproj` 以工程目录中 `config/<name>_fs_config`、`<name>_file_contexts`、`<name>_info` 与已解包目录 `<name>/` 为输入，逐个用内置 mkerofs 生成 EROFS 镜像，旧镜像默认备份为 `.img.bak`；`mksuper` 将目录中各 `<part>.img`/`<part>_a.img`（sparse 自动原地转 raw）合成为带虚拟 A/B 的 `super.img`，并在生成后自动运行 `lpdump` 校验；`lpdump` 支持 raw 与 sparse 输入，输出几何、分区、分组与块设备信息。

## 构建

### 本地构建

需要 Rust stable 1.80 或更高版本。

~~~bash
# 构建整个 workspace
cargo build --workspace

# Release 构建
cargo build --workspace --release

# 运行测试
cargo test --workspace

# 只构建命令行工具
cargo build -p dna-cli --release

# 只构建桌面应用（生成 dna-plus；Linux 需 fontconfig/xkbcommon/gtk3 等系统库）
cargo build -p dna-desktop --release
~~~

构建完成后，命令行程序位于 `target/release/dna`，桌面程序位于 `target/release/dna-plus`。

### Android 构建

通过 Android NDK 交叉编译到 `aarch64-linux-android` 目标：

~~~bash
# 添加 Android 目标
rustup target add aarch64-linux-android

# 设置 NDK 路径（示例）
export ANDROID_NDK_HOME="$HOME/Android/Sdk/ndk/<version>"

# 构建命令行工具（Android）
cargo build -p dna-cli --target aarch64-linux-android --release

# 构建 JNI 动态库（供 Android 应用使用）
cargo build -p dna-jni --target aarch64-linux-android --release
~~~

交叉编译时需要为目标配置 NDK 的 clang 作为 linker，例如在 `.cargo/config.toml` 中：

~~~toml
[target.aarch64-linux-android]
linker = "<NDK>/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android21-clang"
~~~

将 `<NDK>` 替换为实际的 Android NDK 路径。

## 规划中的应用

以下应用目前为规划中，尚未包含在本仓库的 workspace 中：

- **Android 应用**：基于 COUI-Kit（Jetpack Compose）构建，支持 Root 与非 Root 两种模式，最低支持 Android 12（API 31）以上版本。应用将通过 `dna-jni` 调用 `dna-core` 的核心功能。
- **桌面应用**：基于 Slint 构建的桌面端图形界面，与命令行工具共享 `dna-core` 逻辑。Phase 1 骨架已落地于 `crates/dna-desktop`（二进制 `dna-plus`）：窗口、左侧导航（解包/打包/工具/设置）、浅色/深色、文件选择器，以及可工作的「解包」页——在后台线程调用 `dna-core` 完成 sparse→raw 转换并实时显示日志与进度；其余页面与完整解包分发为后续阶段。

## 许可证

DNA+ 以 GNU General Public License v3.0（GPL-3.0）发布，详见 [LICENSE](LICENSE)。

## 致谢

DNA+ 的实现参考并借鉴了以下项目，在此表示感谢：

- [tao1996/DNA_Android](https://github.com/tao1996/DNA_Android) — 原 dna 命令行工具（C/C++）
- [tao1996/dna-tools](https://github.com/tao1996/dna-tools) — 原 dna 命令行工具（C/C++）
- [ItosEO/COUI-Kit](https://github.com/ItosEO/COUI-Kit) — Android 应用规划中使用的 UI 框架
- AOSP（Android Open Source Project）— LP metadata、sparse、boot image 等格式规范与参考实现
- erofs-utils — EROFS 镜像格式参考
- e2fsprogs — ext4 / mke2fs / resize2fs 格式与行为参考
- f2fs-tools — F2FS 镜像格式参考

## 代码来源说明

本仓库全部代码均由 Bailu 模型编写。
