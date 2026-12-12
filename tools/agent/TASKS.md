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
## [ ] ci-build: Investigate and fix the latest build workflow failure
files: .github/workflows/*.yml, Cargo.toml, crates/**/Cargo.toml, crates/**/*.rs
Inspect the latest failed GitHub Actions build workflow run and identify the first actionable failure. Reproduce it locally where possible, fix the underlying issue without weakening tests or removing supported targets, and add or update tests if needed. Run the relevant checks, then verify the Linux, Windows, and Android arm64 build jobs. Record the root cause and verification results in docs/AGENT_LOG.md.
