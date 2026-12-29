# DNA+ task queue for the Bailu agent

Format: `## [ ] id: title` ( `[ ]` open, `[x]` done, `[!]` failed after max rounds — edit and reset to `[ ]` to retry ).
`files:` comma-separated paths or globs sent to Bailu as context. `check:` optional extra shell command that must pass.
Runs top to bottom, one task per workflow run. Add tasks at the end.

## [x] cli-mkerofs: `dna mkerofs` command
files: crates/dna-core/src/erofs/writer.rs, crates/dna-core/src/erofs/mod.rs, crates/dna-core/src/mkerofs.rs, crates/dna-core/src/fstree.rs, crates/dna-cli/src/main.rs, crates/dna-cli/src/cmds/mod.rs, crates/dna-cli/src/cmds/mkerofs.rs
Wire the existing erofs writer (crates/dna-core/src/erofs/writer.rs) into `crates/dna-core/src/mkerofs.rs` and the CLI command `dna mkerofs`, replacing the stub. Options mirror mkfs.erofs as used by dna-tools: `-z lz4|lz4hc|lzma|deflate|zstd[,level]`, `-C <pcluster bytes>`, `--fs-config-file`, `--file-contexts`, `--mount-point`, `-T <timestamp>`, `-U <uuid>`, `-x <xattr level>`, then `<output.img> <source dir>`. Add a CLI-level test that builds a small image from a temp dir and extracts it back with the existing erofs reader, comparing contents.

## [!] cli-mke2fs: `dna mke2fs` command
files: crates/dna-core/src/ext4/writer.rs, crates/dna-core/src/ext4/mod.rs, crates/dna-core/src/mke2fs.rs, crates/dna-core/src/fstree.rs, crates/dna-cli/src/main.rs, crates/dna-cli/src/cmds/mod.rs, crates/dna-cli/src/cmds/mke2fs.rs
Add `pub mod writer;` to crates/dna-core/src/ext4/mod.rs (the writer file exists but is not yet compiled; fix it until its tests pass), then wire the ext4 writer into `crates/dna-core/src/mke2fs.rs` and `dna mke2fs`, replacing the stub. Options mirror the dna-tools mke2fs + e2fsdroid flow: `-t ext4`, `-b <block size>`, `-L <label>`, `-U <uuid>`, `-T <timestamp>`, `-I <inode size>`, `-S <fs_config file>`, `-C <file_contexts>`, `-a <mount point>`, `-s` (sparse output via the sparse module), then `<output.img> <source dir> [size]`. Size 0 or missing = smallest fitting image. Add a CLI-level test that builds and extracts back, comparing contents.

## [!] resize2fs: `dna resize2fs -M` (shrink ext4 to minimum)
files: crates/dna-core/src/ext4/*.rs, crates/dna-cli/src/main.rs, crates/dna-cli/src/cmds/mod.rs
Pure-Rust `resize2fs` supporting `-M` (minimum size) and an explicit new size, for images produced by mke2fs/e2fsdroid (Android layout). Move blocks/inodes out of the tail if needed, fix group descriptors, bitmaps and superblock counts. New module crates/dna-core/src/ext4/resize.rs and crates/dna-cli/src/cmds/resize2fs.rs. Test: build with our writer, shrink, extract back and compare.

## [x] readme: Chinese README
files: Cargo.toml, crates/dna-cli/src/main.rs, LICENSE, docs/AGENT_LOG.md
Write README.md in Chinese: what DNA+ is (pure-Rust rewrite of DNA / dna-tools), architecture (dna-core / dna-cli / dna-jni), subcommand list with one-line usage each, build instructions (cargo, Android NDK target aarch64-linux-android), planned Android app (COUI-Kit Compose, Root and non-Root modes, Android 12+) and Slint desktop app, license GPL-3.0, the single C exception (zstd encoding via the `zstd` crate), credits: tao1996/DNA_Android, tao1996/dna-tools, ItosEO/COUI-Kit, AOSP, erofs-utils, e2fsprogs, f2fs-tools. Also note that all code was written by the Bailu model.

## [x] bootv4: boot v4 / vendor_boot v4 repack fidelity
files: crates/dna-core/src/bootimg/*.rs, crates/dna-core/src/bootimg.rs, crates/dna-core/src/cpio.rs, crates/dna-core/src/compress.rs
repack_boot for boot v4 and vendor_boot v4 must recompress the ramdisk with the same format as the original (detect gzip/lz4-legacy/lz4-frame/xz/lzma/zstd on unpack, store it, reuse on repack) and compute the vendor ramdisk table / bootconfig offsets exactly like AOSP mkbootimg. Add unit tests with synthetic v4 images round-tripped unpack→repack byte-identical when nothing changed.

## [x] ci-build: Investigate and fix the latest build workflow failure
files: .github/workflows/*.yml, Cargo.toml, crates/**/Cargo.toml, crates/**/*.rs
Inspect the latest failed GitHub Actions build workflow run and identify the first actionable failure. Reproduce it locally where possible, fix the underlying issue without weakening tests or removing supported targets, and add or update tests if needed. Run the relevant checks, then verify the Linux, Windows, and Android arm64 build jobs. Record the root cause and verification results in docs/AGENT_LOG.md.

## [x] fix-windows-mkerofs-test: Normalize paths in mkerofs roundtrip test
files: crates/dna-cli/src/cmds/mkerofs.rs
Fix the Windows failure in `cmds::mkerofs::tests::mkerofs_roundtrip_via_cli`. Normalize relative paths in the test helper `collect()` before using them as map keys, using `/` separators on every platform. Keep the roundtrip assertions meaningful; do not weaken or remove the test. Verify the targeted test and the `dna-cli` test suite on Windows, and run the targeted test on Linux. Record the root cause and results in `docs/AGENT_LOG.md`.

## [x] ci-build: Verify and fix cross-platform build workflow
files: .github/workflows/*.yml, Cargo.toml, crates/**/Cargo.toml, crates/**/*.rs
After the Windows mkerofs test fix, inspect the latest build workflow run. Identify any remaining failures in Linux, Windows, or Android arm64 jobs, fix their root causes without disabling tests or removing supported targets, and verify all three jobs. Record the failure cause and verification results in `docs/AGENT_LOG.md`.

## [x] retry-cli-mke2fs: Compile and integrate the ext4 image writer
files: crates/dna-core/src/ext4/*.rs, crates/dna-core/src/mke2fs.rs, crates/dna-core/src/fstree.rs, crates/dna-cli/src/main.rs, crates/dna-cli/src/cmds/mod.rs, crates/dna-cli/src/cmds/mke2fs.rs
The previous `cli-mke2fs` task failed after 6 rounds. First inspect the existing ext4 writer and its test/build errors. Fix and compile the writer, then integrate it into `dna mke2fs`. Support the existing task's requested options and Android-style filesystem metadata handling; preserve sparse output support. Add CLI tests that build an image from a temporary directory and extract it back, comparing file contents and relevant metadata. Run focused tests and the full workspace tests. Do not remove tests or silently drop requested options. Record the root cause and results in `docs/AGENT_LOG.md`.

## [x] retry-resize2fs: Implement and verify ext4 shrinking
files: crates/dna-core/src/ext4/*.rs, crates/dna-cli/src/main.rs, crates/dna-cli/src/cmds/mod.rs
The previous `resize2fs` task failed after 6 rounds. Inspect its failure and current ext4 implementation first. Implement `dna resize2fs -M` and an explicit target size for images produced by this project, correctly updating moved tail data, group descriptors, bitmaps, and superblock counts as required. Add tests that create an image, shrink it, and extract it back to compare contents. Run focused tests and the full workspace tests. Do not claim unsupported image layouts are handled. Record the root cause and results in `docs/AGENT_LOG.md`.

## [x] payload-pack: Implement OTA payload generation
files: crates/dna-core/src/payload.rs, crates/dna-cli/src/main.rs, crates/dna-cli/src/cmds/mod.rs
Implement payload package generation based on the repository's existing payload parsing and project requirements. Before coding, inspect the current implementation and document the supported input/output format and any unresolved format requirements in the task notes or code comments. Add roundtrip or external-tool compatibility tests using synthetic fixtures. Avoid logging secrets or large binary data. Run focused tests and record results in `docs/AGENT_LOG.md`.

## [x] dat-br: Implement dat-br conversion
files: crates/dna-core/src/sdat2img.rs, crates/dna-cli/src/main.rs, crates/dna-cli/src/cmds/mod.rs
Inspect existing `sdat2img` support and implement the missing `.dat.br` conversion workflow, including Brotli decompression and the required transfer-list handling. Add tests using small synthetic fixtures and verify output against expected image contents. Keep existing `sdat2img` behavior intact. Run focused tests and record results in `docs/AGENT_LOG.md`.

## [x] plugin-system: Design and implement a minimal plugin interface
files: crates/dna-core/src/lib.rs, crates/dna-cli/src/main.rs, Cargo.toml
Inspect the current architecture and define a small, documented plugin interface suitable for DNA+ CLI extensions. Implement only a secure, testable first version; do not load arbitrary native code or execute untrusted plugins without an explicit design and safeguards. Add tests and document how plugins are discovered, invoked, and restricted. Record results in `docs/AGENT_LOG.md`.

## [!] terminal-ui: Add an interactive CLI terminal mode
files: crates/dna-cli/src/main.rs, crates/dna-cli/src/cmds/mod.rs, Cargo.toml
Design and implement a minimal interactive terminal mode for discovering and running existing DNA+ commands. Preserve all current non-interactive CLI behavior. Support clean exit, help, and useful error reporting. Add tests for command selection and invalid input, and verify on Windows, Linux, and Android-compatible builds where applicable. Record results in `docs/AGENT_LOG.md`.

## [x] android-app-plan: Define Android app architecture and milestones
files: crates/dna-jni/src/lib.rs, Cargo.toml, README.md
Based on the original DNA+ goal, inspect current JNI/core capabilities and write an implementation plan for an Android app using COUI-Kit. Cover Android 12+, Root and non-Root modes, permission boundaries, JNI/API design, build setup, and test strategy. Do not claim the app is implemented; identify prerequisites and split implementation into small follow-up tasks. Record the plan in `docs/AGENT_LOG.md`.

## [x] desktop-app-plan: Define Slint desktop app architecture and milestones
files: Cargo.toml, crates/dna-cli/src/main.rs, README.md
Inspect the current project and write an implementation plan for Windows and Linux desktop support using Slint. Cover UI/core separation, packaging, platform-specific risks, and tests. Do not claim the desktop app is implemented; identify prerequisites and split implementation into small follow-up tasks. Record the plan in `docs/AGENT_LOG.md`.

## [x] jni-api: JNI API for the Android app
files: crates/dna-jni/src/lib.rs, crates/dna-jni/Cargo.toml, crates/dna-core/src/lib.rs, crates/dna-cli/src/cmds/mod.rs
Turn dna-jni into the app's bridge. Expose to Kotlin class `com.dnaplus.core.Native`: `version()`, `listTools()` (JSON), `run(argsJson: String, callback: ProgressCallback): Int` that runs any dna subcommand in-process (reuse the CLI dispatch; move it into a library fn if needed) and streams log lines and progress (0..100) to the callback, `cancel(jobId)`, and `detectType(path)` returning JSON. All results are JSON strings, errors never panic across JNI. Put the pure-Rust logic behind a testable non-JNI layer and unit-test it (dispatch, JSON shapes, cancel).

## [x] desktop-skeleton: Slint desktop app skeleton
files: Cargo.toml, crates/dna-core/src/lib.rs, crates/dna-cli/src/cmds/mod.rs, README.md
check: cargo build -p dna-desktop
New workspace crate crates/dna-desktop (binary `dna-plus`), Slint UI with a COUI/ColorOS-like look (rounded cards, light/dark, accent blue). Left nav: 解包 (extract img/super/payload/boot), 打包 (mkerofs/mke2fs/lpmake/repack boot/payload pack/dat-br), 工具 (gettype, sparse, fspatch, resize2fs), 设置. Phase 1: the window, navigation, a file picker (rfd crate) and one working page — 解包 — that runs the matching dna-core function on a background thread with a live log view and progress bar. Keep UI in .slint files, logic in Rust. Must build on Linux and Windows (default slint backend). Add unit tests for the non-UI job runner. Notes from the failed first attempt: system libs (fontconfig, xkbcommon, gtk3) are now installed by the workflow; in Slint a Window may not set both `width` and `min-width` (or `height` and `min-height`) — use `preferred-width/preferred-height` plus `min-*`. Use `slint = "1"` with `slint-build` in build.rs, and rfd with default features.

## [x] erofs-lz4hc: Real LZ4HC encoder + big pclusters for mkerofs (images are ~20% bigger than stock)
files: crates/dna-core/src/erofs/zcompress.rs, crates/dna-core/src/erofs/writer.rs, crates/dna-core/src/lz4hc.rs, crates/dna-core/src/lib.rs, crates/dna-cli/src/cmds/mkerofs.rs
check: cargo test -p dna-core erofs
User report: repacking a stock HyperOS vendor (erofs lz4hc, 763 MB) with `dna mkerofs -zlz4hc,9` gives 899 MB. Cause: zcompress uses lz4_flex fast LZ4 for lz4hc (no HC encoder). Implement a pure-Rust LZ4 HC block encoder (hash chains, levels 1-12 like reference lz4hc; level 9 default), in its own module, output must decode with lz4_flex::block::decompress and with the existing erofs decompressor; use it for -zlz4hc. Also implement mkerofs's fixed-output "lz4_0padding" packing like erofs-utils: fill each pcluster with as much input as fits (compress-to-destSize style: binary-search/greedy input length so the compressed output fits blocks*blksz), support `-C <bytes>` (max pcluster size, e.g. 65536) setting big_pcluster when > blksz. Add roundtrip tests and a size test showing HC output is smaller than fast LZ4 on compressible data. Never panic on incompressible data (store plain).

## [x] pack-cmds: Rust ports of the user's dna_pack.sh and dna_super.sh, plus lpdump
files: crates/dna-cli/src/cmds/mod.rs, crates/dna-cli/src/cmds/packproj.rs, crates/dna-cli/src/cmds/mksuper.rs, crates/dna-cli/src/cmds/lpdump.rs, crates/dna-core/src/lp/mod.rs, crates/dna-core/src/lib.rs, README.md
check: cargo test -p dna-core lp && cargo test -p dna-cli
Port two shell scripts the user wrote into pure-Rust `dna` subcommands (no shelling out, no external binaries). Keep all messages in Chinese as the scripts print them.
1) `dna packproj <proj_dir> [--out <dir>] [-z lz4hc,9] [-C 65536] [-T 1230768000] [--no-backup] [part...]`: proj_dir holds `config/<name>_fs_config`, `config/<name>_file_contexts`, `config/<name>_info` and unpacked dirs `<name>/`. With no parts, pack every name that has both `config/<name>_fs_config` and `<name>/`; a given part `p` also matches `p_a`. For each: mount-point = name, unless fs_config has no `^name/` lines but has `^base/` (name minus `_a`/`_b`), then base. Drop file_contexts lines containing any non-ASCII byte (report count). Build erofs via the in-process mkerofs (same options) to `<out>/.<name>.new.img`, then rename old `<name>.img` to `.img.bak` (unless --no-backup) and move the new one in. Warn if size % 4096 != 0. Print progress percent (files dumped / total entries), elapsed time, new size MB, and old size (from .bak or `size=` in _info). Continue on failure, print a summary (成功/失败 lists, total *.img MB in out). Default out = proj_dir.
2) `dna mksuper <img_dir> [-o <out>] [--size 13421772800] [--group qti_dynamic_partitions] [--parts "odm product system system_dlkm system_ext vendor vendor_dlkm"] [--readonly] [--sparse] [--backup]`: for each part take `<p>.img` or `<p>_a.img`; convert sparse (magic 3aff26ed) to raw in place via core simg2img; require size % 4096 == 0; sum sizes; limit = super size - 10 MiB, fail if exceeded (print 合计/上限/余量); check free disk space on the output fs (need super size, or sum for sparse, + 128 MiB; use statvfs via rustix or nix pure-Rust bindings, skip on Windows); call core lpmake in-process with metadata-size 65536, 3 slots, super name `super`, groups `<group>_a` and `<group>_b` both = super size, --virtual-ab, `p_a:none|readonly:size:<group>_a` with image and `p_b:...:0:<group>_b`; write `.super.new.img` then move to output (default `<img_dir>/super.img`); print size and elapsed time; then run lpdump on the result (raw only).
3) `dna lpdump <super.img>`: print LP metadata like AOSP lpdump (geometry, slot 0 metadata: partitions with attrs/extents/group, groups with max size, block devices, VAB flag). Sparse input works. Reuse the existing lp reader in dna-core; add unit tests building a super with core lpmake and checking lpdump output fields.

## [x] android-pack-cmds: Android app uses packproj / mksuper / lpdump (after pack-cmds)
files: android/app/src/main/java/com/dnaplus/core/Ops.kt, android/app/build.gradle.kts
check: cargo test -p dna-cli
User assigned this Android change to Bailu. Only edit the two files listed. In Ops.kt, replace the erofs branch of the image pack function (currently builds the mkerofs command itself: mount-point calibration, ASCII-only file_contexts, temp+.bak) with one call `$dna packproj <project dir> --out <out dir> -z <alg>,<level> -C 65536 <part>` using the same Shell/exec helpers and quoting (`q()`), keeping the option values from the UI. Replace the body of `mksuper` (currently builds lpmake args, alignment/limit/free-space checks) with one call to `$dna mksuper` passing the UI options (size, group, sparse, image dir, output `$out/super.img`, partition list from the selected images), then `$dna lpdump` on the result when not sparse, logging output; keep the existing zstd step after it. Use the exact flags that pack-cmds implemented (read crates/dna-cli/src/cmds/packproj.rs and mksuper.rs usage text). Bump versionName by one patch. The android workflow builds the APK on push.

## [x] mkerofs-speed: mkerofs is far too slow (lz4hc never finishes on a real vendor)
files: crates/dna-core/src/erofs/zcompress.rs, crates/dna-core/src/lz4hc.rs, crates/dna-core/src/erofs/writer.rs
check: cargo test -p dna-core erofs && cargo test -p dna-core lz4hc
Measured on a 2-CPU runner with release build: `dna mkerofs -z lz4hc,9 -C 65536 out.img dir` on a 48 MB dir (vendor/etc) does not finish in 60 s; a 1.2 GB vendor ran 20 min without writing anything. Plain `-z lz4` takes 18 s for 48 MB (2.7 MB/s). erofs-utils mkfs.erofs does lz4hc,9 on 1.2 GB in about a minute. Likely causes: the fill-each-pcluster search recompresses the input many times per pcluster (binary search over input length), and lz4hc allocates/zeroes a big hash/chain table on every call. Fix: implement a real compress-to-destSize LZ4HC (single pass that stops when the output would exceed the target, returning bytes consumed, like LZ4_compress_HC_destSize), reuse one encoder state per thread instead of reallocating, and compress files in parallel across threads (std::thread / scoped threads, no new C deps) while keeping output deterministic. Target: >= 20 MB/s per core for lz4hc,9 on typical vendor data. Add a test that compresses 8 MB of mixed data via the pcluster path under a time budget (e.g. < 5 s in release, mark #[ignore] for debug if needed) and roundtrip-checks it with the existing reader. Keep output byte-compatible with the erofs reader and kernel (lz4_0padding, big_pcluster when -C > blksz).

## [x] desktop-pages: Slint desktop remaining pages
files: crates/dna-desktop/src/*.rs, crates/dna-desktop/ui/*.slint, crates/dna-desktop/Cargo.toml
check: cargo build -p dna-desktop
Implement the 打包, 工具 and 设置 pages from desktop-skeleton, each calling dna-core through the existing job runner with log + progress. 设置: output directory, theme (follow system/light/dark), language (zh/en). Persist settings to a TOML file in the platform config dir (dirs crate). Add the dna-desktop binary to the linux and windows jobs in .github/workflows/build.yml (build + upload artifact).

## [x] android-skeleton: Android app skeleton (COUI-Kit, Root/non-Root) — reassigned: the Android app (android/) is written by Hark, not Bailu; do not edit android/
files: crates/dna-jni/src/lib.rs, README.md
check: cd android && gradle -q assembleDebug --no-daemon
Create android/ Gradle project (Kotlin DSL, Kotlin + Jetpack Compose, minSdk 31, targetSdk 35, package com.dnaplus). UI uses COUI-Kit (https://github.com/ItosEO/COUI-Kit): depend on it through JitPack if it is published there, otherwise use Material3 with a COUI-like theme and leave a clear TODO. Screens: 首页 (mode badge Root / 非 Root, recent jobs), 解包, 打包, 工具, 设置. Root mode via libsu (com.github.topjohnwu.libsu) runs the bundled `dna` binary as root for partition dumps; non-Root mode works on files picked with SAF (copy into app storage, run through JNI). Load libdna_jni.so from jniLibs (built in CI, not committed) and guard with a friendly error when missing. Add a workflow .github/workflows/android.yml that builds the Rust libs with cargo-ndk into android/app/src/main/jniLibs and then runs `gradle assembleDebug`, uploading the APK.

## [x] win-tests: Fix the two writer tests that fail on Windows
files: crates/dna-core/src/erofs/writer.rs, crates/dna-core/src/ext4/writer.rs, crates/dna-core/src/fstree.rs
On the windows-latest CI job these fail (Linux passes): `erofs::writer::tests::uncompressed_roundtrip` at erofs/writer.rs:1064 — `got.get("dir1/hello.txt")` is None (the extracted-path map keys most likely use `\` on Windows; build keys from path components joined with `/`); and `ext4::writer::tests::roundtrip` at ext4/writer.rs:1555 — left 319, right 17 (likely a mode/permission or count derived from Windows file metadata; the tree builder must not read Unix modes from the host on Windows, use fs_config or defaults 0644/0755). Make image building and these tests platform-independent: always use `/` inside images and never depend on host permission bits on Windows.

## [x] mkerofs-parallel: mkerofs lz4hc still ~1.7 MB/s, single-threaded
files: crates/dna-core/src/erofs/zcompress.rs, crates/dna-core/src/lz4hc.rs, crates/dna-core/src/erofs/writer.rs
check: cargo test -p dna-core erofs
Measured after mkerofs-speed (release, 2-CPU box): `dna mkerofs -z lz4hc,9 -C 65536` on a real 1.2 GB vendor tree took 11m53s real / 11m19s user (so only one core used); erofs-utils does it in about a minute. Output size is fine (624 MB vs stock 654 MB) and it now round-trips. Make it fast: compress files on all cores (std::thread::scope with a work queue over regular files, results written in deterministic order), and profile lz4hc,9 itself (avoid per-call table zeroing/allocation, use a proper hash-chain with bounded attempts like reference LZ4HC level 9 = 256 attempts). Target >= 20 MB/s per core. Do NOT change the on-disk format: keep the big-pcluster rule that every compressed pcluster spanning >1 lcluster writes CBLKCNT in its first NONHEAD (fixed by Hark in zcompress.rs), keep lz4_0padding. Add a regression test: build a big-pcluster image from files whose tail pcluster is 1 block and extract them byte-identical.

## [x] pure-rust-zstd: Drop the C zstd crate — DONE 2026-12-27: re-opened by user; C zstd encoder removed, ruzstd Fastest used for all levels; later replaced by zstd-native with real levels 1-22
files: crates/dna-core/Cargo.toml, crates/dna-core/src/compress.rs, crates/dna-core/src/zstdcmd.rs, crates/dna-core/src/erofs/zcompress.rs, crates/dna-core/src/erofs/decompress.rs, crates/dna-core/src/payload/mod.rs, README.md
check: cargo tree -p dna-core -i zstd-sys 2>&1 | grep -q "did not match" && cargo test -p dna-core
The user requires the whole project in Rust: remove the `zstd` crate (it wraps C libzstd via zstd-sys) from dna-core. Encode with `ruzstd` (already a dependency; use its encoding module, e.g. ruzstd::encoding::compress_to_vec / FrameCompressor with the best level it offers) and decode with ruzstd as now. Map user-facing levels (1-22) onto the levels ruzstd supports and document the mapping. Replace every `zstd::` call (compress.rs, zstdcmd.rs streaming encoder, erofs zcompress, test helpers in erofs/decompress.rs and payload/mod.rs). Output must stay valid zstd frames that standard zstd can decode (roundtrip tests). Remove the "C zstd exception" wording from README; the project is now 100% Rust with no C code.
Note (retry): the previous attempt failed after 6 rounds. Keep it minimal: if ruzstd's encoder only offers Fastest/Default, map levels 1-22 onto those, drop the multithread feature, and do not touch unrelated code. Make `cargo test -p dna-core` pass with no timing-sensitive assertions added.

## [x] erofs-verify: `dna erofs-check` and real-world roundtrip tests
files: crates/dna-core/src/erofs/reader.rs, crates/dna-core/src/erofs/zmap.rs, crates/dna-core/src/erofs/writer.rs, crates/dna-core/src/erofs/zcompress.rs, crates/dna-cli/src/main.rs, crates/dna-cli/src/cmds/mod.rs
check: cargo test -p dna-core erofs
Two writer bugs reached real images unnoticed (xattr header byte order; missing CBLKCNT for 1-block big pclusters truncating 31 vendor files). Add a validator so this cannot happen again: `dna erofs-check <img>` walks every inode, decodes every compressed extent of every regular file to its full i_size, checks xattrs parse (security.selinux present when any inode has one), symlink targets, dir entries sorted, nid bounds; prints a summary and exits non-zero on any error. Add roundtrip tests that build images (uncompressed, lz4, lz4hc with -C 65536, zstd if available) from a generated tree with: files of sizes 0, 1, 4095, 4096, 4097, 65535, 65536, 65537, ~450 KB mixed compressible/incompressible tails, symlinks, empty dirs, a dir with >200 entries, fs_config uid/gid/mode/capabilities and file_contexts labels; then extract and require byte-identical content, identical modes/owners, and identical labels; and run the checker on each image. Keep each test under 10 s in release.

## [x] ext4-verify: mke2fs roundtrip on real-world-like trees
files: crates/dna-core/src/ext4/writer.rs, crates/dna-core/src/ext4/mod.rs, crates/dna-core/src/mke2fs.rs, crates/dna-core/src/resize2fs.rs
check: cargo test -p dna-core ext4
Same idea for ext4 (used for vendor_dlkm/odm etc.): roundtrip tests with the same generated tree (sizes around block and extent boundaries, files > 128 MiB sparse-ish data via a generator, symlinks short/long (fast vs slow symlink), >200-entry dirs needing htree or multi-block dirs, xattrs security.selinux + capabilities, fs_config and file_contexts), then extract with the ext4 reader and require byte-identical content, modes, owners, labels; also after `resize2fs -M`. Fix any writer/reader bug found. Keep each test under 10 s in release.

## [x] erofs-check-cli: wire `dna erofs-check` + make mkerofs actually parallel
files: crates/dna-core/src/erofs/reader.rs, crates/dna-core/src/erofs/zcompress.rs, crates/dna-core/src/erofs/writer.rs, crates/dna-core/src/lz4hc.rs, crates/dna-cli/src/main.rs, crates/dna-cli/src/cmds/mod.rs
check: cargo test -p dna-core erofs && cargo run -q --release -p dna-cli -- --help | grep -q erofs-check
1) erofs-verify added the verifier in dna-core (reader.rs "Image verification") but `dna erofs-check <img>` is NOT in the CLI (`dna --help` has no such command). Add crates/dna-cli/src/cmds/erofs_check.rs and register it; exit code non-zero on any error; print inode/file counts and errors.
2) Measured after mkerofs-parallel on a 2-CPU box: `dna mkerofs -z lz4hc,9 -C 65536` on a real 1.2 GB vendor tree = 9m17s real, 7m54s user, so still ~1 core and ~2.2 MB/s. The image round-trips perfectly (keep it that way). Find why threads are not used (likely the parallel section only covers small files or holds a lock / runs per-pcluster serially for big files) and compress big files in parallel too (split a file into independent pcluster-aligned segments, compress segments concurrently, then assemble in order — output must be byte-identical to the serial path). Also profile lz4hc level 9 itself; target >= 20 MB/s per core. Add a test asserting parallel and serial output are identical.

## [x] erofs-root-owner: mkerofs ignores fs_config for the root dir
files: crates/dna-core/src/erofs/writer.rs, crates/dna-core/src/erofs/tree.rs, crates/dna-cli/src/cmds/mkerofs.rs
check: cargo test -p dna-core erofs
Real OPPO vendor: fs_config has `/ 0 2000 0755` and `vendor/ 0 2000 0755`. After `dna mkerofs --fs-config-file ... --mount-point /vendor` and `dna extract`, the root inode comes back as uid 0 gid 0 (`/ 0 0 0755`, `vendor/ 0 0 0755`). Everything else (3898 inodes, data, file_contexts) round-trips exactly. Apply the fs_config entry for the root (keys "/", "", and "<mount>/" e.g. "vendor/") to the root inode uid/gid/mode. Add a test.
