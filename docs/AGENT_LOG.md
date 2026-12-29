# Agent Log

## desktop-app-plan — Slint desktop app architecture and milestones (PLAN ONLY)

**Status:** Planned, **not implemented**. There is no desktop crate, no Slint
dependency, and no GUI entry point in this repository today. This entry only
records the architecture, prerequisites, risks, and follow-up tasks so a later
task can implement it incrementally. `Cargo.toml` (workspace members
`dna-core`, `dna-cli`, `dna-jni`), `crates/dna-cli/src/main.rs`, and the
existing CLI behaviour are unchanged by this plan.

### 1. Current state (inspected)

- Workspace (`Cargo.toml`): `resolver = "2"`, members `crates/dna-core`,
  `crates/dna-cli`, `crates/dna-jni`; release profile `opt-level = 3`,
  `lto = true`, `codegen-units = 1`, `strip = true`. Rust stable 1.80+,
  edition 2021.
- `dna-core` (`lib name = dna_core`): all logic, no printing. Shared contract
  used below: `error::{DnaError, Result}` re-exported from `lib.rs`;
  `gettype::{detect_bytes, gettype}`, `getsize::dir_size`,
  `sparse::{simg2img, img2simg, is_sparse}`,
  `sdat2img::{sdat2img, default_output}`, plus modules `fspatch`, `unzip`,
  `lp`, `payload`, `compress`, `cpio`, `bootimg`, `ext4`, `erofs`, `f2fs`,
  `extract`, `mke2fs`, `mkerofs`, `zstdcmd`, `plugin`.
- `dna-cli` (bin `dna`): hand-rolled getopt-style parsing and all printing.
  Command table in `crates/dna-cli/src/main.rs` (`COMMANDS`, 20 entries):
  `zstd`, `unzip`, `gettype`, `getsize`, `fspatch`, `extract`, `repack_boot`,
  `sdat2img`, `dat-br`, `mke2fs`, `resize2fs`, `mkerofs`, `lpunpack`,
  `lpmake`, `img2simg`, `simg2img`, `payload`, `payload-pack`, `plugins`, `plugin`.
  Each subcommand is `crates/dna-cli/src/cmds/<name>.rs` exposing
  `pub fn run(args: &[String]) -> i32`.
- `dna-jni` (cdylib `dna_jni`, `jni = "0.21"`): the only `unsafe`/FFI part.
- `README.md` already lists a Slint desktop app under "规划中的应用" (planned,
  not in the workspace) sharing `dna-core` with the CLI.
- Approved `dna-core` dependencies are pure Rust with one exception (`zstd`
  crate, C library, encoding only). **Slint is not currently approved** — see
  prerequisites. Nothing in this plan may add a dependency to `dna-core`
  without a separate decision; the desktop crate would carry its own deps.

### 2. Target architecture: UI / core separation

- 2026-12-12 06:41 desktop-app-plan done in 1 round(s) by bailu-2.9-preview: Define Slint desktop app architecture and milestones
- 2026-12-12 08:14 jni-api done in 3 round(s) by bailu-2.8, bailu-2.9-preview: JNI API for the Android app
- 2026-12-12 08:52 desktop-skeleton FAILED after 6 rounds: Slint desktop app skeleton
- 2026-12-12 09:46 desktop-skeleton done in 6 round(s) by bailu-2.9-preview: Slint desktop app skeleton
- 2026-12-12 16:30 erofs-lz4hc done in 2 round(s) by bailu-2.9-preview: Real LZ4HC encoder + big pclusters for mkerofs (images are ~20% bigger than stock)
- 2026-12-12 17:04 pack-cmds done in 2 round(s) by bailu-2.9-preview: Rust ports of the user's dna_pack.sh and dna_super.sh, plus lpdump
- 2026-12-12 17:09 android-pack-cmds done in 2 round(s) by bailu-2.9-preview: Android app uses packproj / mksuper / lpdump (after pack-cmds)
- 2026-12-13 desktop-pages (63a81c8) was finished by Bailu but lost: push rejected because it edited .github/workflows/build.yml. Agent now skips .github/ writes; re-queued.
- 2026-12-13 15:32 mkerofs-speed done in 1 round(s) by bailu-2.9-preview: mkerofs is far too slow (lz4hc never finishes on a real vendor)
- 2026-12-13 16:20 desktop-pages done in 1 round(s) by bailu-2.8-free: Slint desktop remaining pages
- 2026-12-13 16:28 win-tests done in 1 round(s) by bailu-2.9-preview: Fix the two writer tests that fail on Windows
- 2026-12-13 17:44 pure-rust-zstd FAILED after 6 rounds: Drop the C zstd crate, use pure-Rust zstd everywhere
- 2026-12-13 18:52 mkerofs-parallel CRASHED (RuntimeError: all Bailu models failed: HTTP Error 503: Service Unavailable): mkerofs lz4hc still ~1.7 MB/s, single-threaded
- 2026-12-16 04:08 mkerofs-parallel CRASHED (RuntimeError: all Bailu models failed: HTTP Error 503: Service Unavailable): mkerofs lz4hc still ~1.7 MB/s, single-threaded
- 2026-12-17 06:11 mkerofs-parallel done in 1 round(s) by bailu-2.9-preview: mkerofs lz4hc still ~1.7 MB/s, single-threaded
- 2026-12-17 06:31 pure-rust-zstd FAILED after 6 rounds: Drop the C zstd crate, use pure-Rust zstd everywhere
- 2026-12-17 06:43 erofs-verify done in 1 round(s) by bailu-2.9-preview: `dna erofs-check` and real-world roundtrip tests
- 2026-12-17 06:50 ext4-verify done in 1 round(s) by bailu-2.9-preview: mke2fs roundtrip on real-world-like trees
- 2026-12-17 17:29 erofs-check-cli CRASHED (RuntimeError: all Bailu models failed: HTTP Error 404: Not Found): wire `dna erofs-check` + make mkerofs actually parallel
- 2026-12-18 05:21 erofs-check-cli done in 2 round(s) by bailu-2.9-preview: wire `dna erofs-check` + make mkerofs actually parallel
- 2026-12-18 08:18 erofs-root-owner done in 2 round(s) by bailu-2.9-preview: mkerofs ignores fs_config for the root dir
- 2026-12-27 pure-rust-zstd done: Drop the C zstd crate; encode with ruzstd Fastest (superseded, see below)
- 2026-12-27 pure-rust-zstd follow-up: replaced the Fastest-only ruzstd encoder with pure-Rust `zstd-native` 0.5.1 (levels 1-22, multithread)

## pure-rust-zstd — Drop C zstd encoder (re-opened 2026-12-27; level mapping below superseded by the follow-up)

**Status:** Done.

### Change
- Removed the `zstd` / `zstd-sys` / C libzstd dependency from `dna-core`.
- Encoding now uses `ruzstd::encoding` (`compress` / `compress_to_vec`) via helpers in `crates/dna-core/src/zstdcmd.rs` (`map_level`, `compress_bytes`, `compress_stream`).
- Call sites updated: `compress.rs`, `erofs/zcompress.rs`, test helpers in `erofs/decompress.rs` and `payload/mod.rs`.
- README: removed the "唯一的 C 例外" wording; documented level/`-T` mapping.
- `tools/agent/TASKS.md`: marked pure-rust-zstd DONE (was DROPPED 2026-12-17).

### Level / threads mapping
- User levels `1..=22` all map to `ruzstd::encoding::CompressionLevel::Fastest` (≈ reference zstd level 1).
- `Default` / `Better` / `Best` in ruzstd 0.8/0.9 call `unimplemented!()` — must not be selected.
- `-T` / `--threads` (including `-T0`) remain accepted by the CLI for compatibility; the encoder is single-threaded and ignores the threads argument.

### Left as-is (and why)
- `android/` Kotlin/Compose UI and Gradle: written by Hark; not the image-processing core; rewriting would break the app.
- `tools/agent/agent.py` CI automation script: platform automation, not core.
- `.slint` UI markup: compiled by the Rust Slint crate.
- OS FFI only: `statvfs` (mksuper free-space check), Windows `GetFileInformationByHandle` (fstree), JNI `extern "system"` — Rust calling the platform, not a C implementation of DNA+.

### Verification (Asia/Shanghai)
- `cargo tree -p dna-core -i zstd-sys` → `package ID specification zstd-sys did not match any packages`
- `cargo tree -i zstd-sys` (workspace) → same (no zstd-sys)
- `cargo test -p dna-core`: 188 passed, 1 ignored
- `cargo test -p dna-core -p dna-cli -p dna-jni`: all passed
- `cargo test --workspace`: fails building `dna-desktop` (missing system `pkg-config` / fontconfig on this box) — unrelated to zstd
- `cargo build -p dna-cli --release`: ok; smoke `dna zstd -3` and `-19 -T0` roundtrip ok



## pure-rust-zstd follow-up — real levels with zstd-native (2026-12-27)

**Status:** Done.

### Why
- The previous pass encoded with `ruzstd`, whose encoder only implements `CompressionLevel::Fastest`; every level 1..=22 collapsed to Fastest, regressing the ratio (e.g. `compress.rs` level 19, erofs zstd default level 3).

### Change
- `dna-core` now depends on `zstd-native = "0.5.1+zstd.1.6.0"` (BSD-3-Clause, compatible with GPL-3.0; pure Rust, zero dependencies, rust-version 1.89).
- `crates/dna-core/src/zstdcmd.rs`: `map_level` removed. `compress_bytes` → `zstd_native::compress` (one-shot, same bytes as the former `zstd::bulk::compress`; used by erofs zcompress and test helpers). New `compress_bytes_streamed` → streaming encoder (same bytes as the former `zstd::stream::encode_all`; used by `compress.rs` at level 19). `compress_stream` → `zstd_native::Encoder`; `threads > 1` calls `set_workers(threads)`.
- Decoding unchanged (`ruzstd`).
- Comment in `erofs/zcompress.rs` no longer mentions the C `zstd` crate.

### Levels / threads
- Levels 1..=22 are honoured as before; CLI default 3, `--ultra` for 20-22 unchanged.
- `-T#` / `-T0` (resolved by the CLI to the CPU count) enable multithreaded compression.

### Size comparison vs original C encoder (original zip built in /workspace/dna-plus/orig)
- 7,130,363-byte generated source-like text: L3 1,474,807 (C) = 1,474,807 (new); L19 999,350 = 999,350. Previous ruzstd build at -3: 2,596,722.
- 1,546,240-byte tar of the sources: L3 328,628 = 328,628; L19 256,921 = 256,921. Previous ruzstd build at -3: 507,042.
- L1, L9, L22 and `-T0`/`-T2`/`-T4` outputs are byte-identical to the C encoder too.

### Verification
- `cargo test -p dna-core -p dna-cli -p dna-jni`: all passed (dna-core 189 passed, 1 ignored; includes new `levels_are_honoured`).
- `cargo build -p dna-cli --release`: ok.
- `cargo tree -i zstd-sys` / `cargo tree -i zstd`: no match.
