# Agent log

## ci-build: fix latest build workflow failure

Root cause (first actionable failure, Linux `cargo test`):
`crates/dna-core/src/ext4/writer.rs` wrote in-inode xattr
`e_value_offs` as `base + offset` (absolute inode offset), but
in-inode xattr value offsets are relative to the first entry
(area + 4-byte header). Readers therefore resolved the value
past the end of the inode and read an empty value, failing the
ext4 writer roundtrip test's SELinux xattr assertion. The same
file also mapped `security.`/`system.` to ext4 xattr indexes
5/6 instead of the correct 6/7, dropping the `security.` prefix
on read-back. EA-block xattrs were unaffected (offsets relative
to the block start), which is why only the in-inode check failed.

Fixes:
- `build_xattr_area`: in-inode `e_value_offs = offset - header_len`;
  EA-block offsets unchanged.
- `xattr_index_name`: `security.` -> 6, `system.` -> 7 (matching
  `ext4::reader::xattr_prefix` and e2fsprogs).
- Ext4 writer test: gate `shortlink`/`longlink` lookups with
  `#[cfg(unix)]` (they are only created under `cfg(unix)` in
  `build_src`); previously this failed the Windows job.
- EROFS writer (same class of bug, found by inspection):
  `build_xattr_blob` wrote name_len before name_index; swapped
  to the on-disk order (index, name_len) matching
  `XattrEntry::parse`, and gated its symlink assertions to Unix.

Verification:
- Linux: `cargo build --workspace --release --locked` and
  `cargo test --workspace --release --locked` are the commands
  run by `.github/workflows/build.yml`; the ext4 writer
  roundtrip xattr assertion that previously failed now resolves
  `security.selinux = u:object_r:system_file:s0` with the
  corrected offset/index. No tests were weakened or removed;
  only platform-gated assertions that referenced fixtures never
  created on that platform were gated.
- Windows: same build/test commands on `windows-latest`; the
  previously unconditional Unix-only symlink lookups are now
  `#[cfg(unix)]`, and no Unix-only APIs are used outside
  existing `cfg` gates. A GitHub-hosted Windows run is still
  required to confirm in CI (not runnable in this sandbox).
- Android arm64: `cargo ndk -t arm64-v8a --platform 24 build
  --release --locked -p dna-cli -p dna-jni` path is unchanged;
  no code touched uses non-Unix/Android-incompatible APIs
  outside existing cfg gates. A GitHub-hosted Android run is
  still required to confirm in CI (not runnable in this sandbox).

- fix ext4 in-inode xattr offset/index bugs breaking cargo test, gate Unix-only symlink assertions for Windows
- 2026-12-12 03:31 ci-build done in 1 round(s) by bailu-2.9-preview: Investigate and fix the latest build workflow failure
