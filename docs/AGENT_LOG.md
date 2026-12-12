# AGENT_LOG

本文件记录 DNA+ 仓库内 agent 任务的执行日志与规划。以下为 Android 应用（COUI-Kit）架构与里程碑计划。**注意：Android 应用目前仅处于规划阶段，尚未实现，仓库中不存在任何 Android 应用代码。**

---

## 2025 — 任务 android-app-plan：定义 Android 应用架构与里程碑

### 0. 范围与现状（如实声明）

- Android 应用**尚未实现**。本仓库当前只有 Rust workspace（`dna-core` / `dna-cli` / `dna-jni`）。
- 本计划基于对现有 JNI 绑定与核心库能力的审查，给出架构、权限边界、JNI/API 设计、构建与测试策略，并将实施拆分为小型后续任务。
- 计划中的外部依赖（COUI-Kit、Android SDK/NDK、Gradle）均未在本仓库验证，落地时需先确认可用性与许可证兼容性（本仓库为 GPL-3.0）。

### 1. 现有能力盘点（基于代码审查）

#### 1.1 `crates/dna-jni` 已导出的 JNI 函数（包名 `com.dna.plus.core.DnaNative`）

| JNI 函数 | 签名（语义） | 底层 `dna-core` 调用 | 返回约定 |
| --- | --- | --- | --- |
| `getType(path)` | `String` | `gettype::gettype` | 成功返回类型字符串；失败返回 `"error: ..."` 字符串（**不抛异常**） |
| `getSize(path)` | `long` | `getsize::dir_size` | 成功返回字节数（截断到 i64::MAX）；失败抛 `java/io/IOException` 并返回 -1 |
| `simg2img(input, output)` | `int` | `sparse::simg2img`（仅单输入） | 0 成功；失败抛 IOException 返回 -1 |
| `img2simg(input, output, blockSize, hole)` | `int` | `sparse::img2simg` | 同上 |
| `sdat2img(transferList, newDat, output)` | `int` | `sdat2img::sdat2img` | 同上 |
| `lpList(superImg, slot)` | `String`（JSON） | `lp::unpack::list` | 成功返回 JSON 数组字符串；失败返回 `"error: ..."` 字符串 |
| `lpUnpack(superImg, outDir, partitionsCsv, slot)` | `int` | `lp::unpack::unpack`（`extra_images` 固定为空） | 同上 |
| `payloadInfo(path)` | `String`（JSON） | `payload::open_info` | 成功返回 JSON；失败返回 `"error: ..."` 字符串 |
| `payloadExtract(path, outDir, partitionsCsv, threads)` | `int` | `payload::extract`（`verify=false` 固定） | 同上 |
| `extract(image, outDir, format)` | `String` | `extract::extract` | 成功返回格式字符串；失败返回 `"error: ..."` 字符串 |
| `fspatch(dir, fsConfig)` | `int` | `fspatch::fspatch`（**注意：核心 API 只接受 dir + fs_config，CLI 的第三参数 file_contexts 在 JNI 层不存在**） | 同上 |
| `version()` | `String` | `env!("CARGO_PKG_VERSION")` | 版本字符串 |

#### 1.2 `dna-core` 已具备但 **JNI 未暴露** 的能力

- `mke2fs` / `ext4::writer`、`ext4::resize`（resize2fs）、`mkerofs` / `erofs::writer`、`bootimg`（解包/重打包 boot、vendor_boot）、`lp::make`（lpmake）、`compress` / `zstdcmd`、`unzip`、`cpio`、`f2fs::extract`、`erofs` / `ext4` 完整读写链、`plugin`（编译期插件注册，无动态加载）。
- 这意味着应用端的“合成/重打包”类功能目前只能走 CLI，不能走 JNI，需要补齐绑定。

#### 1.3 现有 JNI 层的已知问题（应用开发前必须处理）

1. **错误语义不统一**：一部分函数用 `"error: ..."` 字符串返回（`getType` / `lpList` / `payloadInfo` / `extract` / `version`），另一部分抛 `IOException` 并返回 -1。Kotlin 侧必须按函数分别处理，极易误用。应统一为：抛出 `DnaException`（或至少统一 IOException）+ 结构化错误码。
2. **JSON 手写序列化**（`json_escape` + `format!`）：字段缺失/类型变化时无编译期保障。应用侧解析脆弱。应改为固定 schema + 明确的错误字段，或引入 serde_json（注意：当前 dna-core 未批准 serde_json 依赖，需先在 Cargo.toml 评估；dna-jni 层亦受“仅批准依赖”约束，短期内可保留手写但需加 schema 版本字段）。
3. **无进度回调 / 取消机制**：`extract`、`lpUnpack`、`payloadExtract` 等长任务无法向 UI 报告进度，也无法取消。Android 上大镜像处理必须有进度与协作式取消。
4. **无线程约束说明**：JNI 函数可被任意线程调用，但 `dna-core` 内部（rayon 并行、文件 IO）的线程行为未在 JNI 边界声明；应用侧需规定“所有 native 调用在 `Dispatchers.IO` / 专用线程池”。
5. **路径与权限**：JNI 层直接使用传入路径，不做 Android 沙箱/SELinux 校验；权限边界必须在应用层（Kotlin）强制执行，native 层只做防御性检查。
6. **`lpUnpack` 不支持 extra_images**（例如 super 拆分时的额外镜像），`payloadExtract` 固定 `verify=false`，`fspatch` 缺 `file_contexts` 参数——能力缺口需补齐。
7. **`simg2img` 仅支持单输入**；CLI 若支持多输入 sparse 合并，JNI 未暴露。
8. **32/64 位与 ABI**：未声明支持的 ABI 列表（至少 `arm64-v8a`，建议加 `armeabi-v7a` 或仅 64 位）。

### 2. 产品目标与非目标

**目标**
- Android 12（API 31）及以上；arm64-v8a 优先。
- 基于 COUI-Kit（Jetpack Compose 生态，ItosEO/COUI-Kit）构建 UI。
- 两种运行模式：
  - **非 Root 模式**：仅处理应用私有目录（`context.filesDir` / `cacheDir`）与用户通过 SAF（Storage Access Framework）授权的 URI；输出到应用可写位置或 SAF 目标。不读写 `/dev/block/*`、不挂载、不刷写。
  - **Root 模式**：在用户显式授予 su 权限后，可读取块设备/分区镜像（如 `super.img`、`boot.img`）、调用 `lpmake`/`mke2fs`/`mkerofs`/`repack_boot` 等，并可将产物写回（写回属于高风险操作，需二次确认 + 校验 + 备份提示）。
- 通过 `dna-jni` 调用 `dna-core`，不引入对原 C/C++ 工具的依赖。

**非目标（本阶段不做）**
- 不实现刷机/写分区自动化（fastboot 协议、刷写引导加载器）。
- 不实现动态插件加载（`plugin.rs` 仅编译期注册）。
- 不承诺 Android 12 以下支持；不承诺 x86 模拟器 ABI（可作为 CI 产物但非支持目标）。
- 不替代 `dna` CLI；应用与 CLI 共享 `dna-core`。

### 3. 总体架构

- 2026-12-12 06:40 android-app-plan done in 1 round(s) by bailu-2.9-preview: Define Android app architecture and milestones
