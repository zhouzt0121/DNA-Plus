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


## terminal-ui — interactive CLI terminal mode (local retry; platform checks pending)
- 2026-12-24: Bailu 2.8 did not return code in this retry; implemented `dna interactive` locally in Rust using the existing command table and dispatcher. Supports numbered/name selection, help, quit/EOF, quoted and escaped arguments (including Windows paths), and recovery after invalid input or command errors.
- Verification: `cargo test -p dna-cli` passed (17 unit tests and 2 command-registry integration tests); `git diff --check` passed.
- Cross-platform CI on PR commit `4dd0244`: Linux and Android passed; the Windows build passed but tests exposed `dna-jni::tests::dispatch_via_json_string` constructing JSON with an unescaped Windows path.
- Fix: build the test input with `serde_json::to_string` (`serde_json` added as a dev-dependency). Both `cargo test -p dna-jni --lib dispatch_via_json_string` and `cargo test --workspace --release --locked` pass locally; keep this task open until CI on the updated branch confirms the fix.
