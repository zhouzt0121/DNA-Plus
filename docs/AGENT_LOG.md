# Agent Log

## fix-windows-mkerofs-test: Normalize paths in mkerofs roundtrip test

### Root cause

`cmds::mkerofs::tests::collect()` built map keys with
`p.strip_prefix(base).unwrap().to_string_lossy().into_owned()`. On Windows,
`Path` stringification uses `\` as the separator, so extracted files were
keyed as e.g. `sub\nested.txt` (and directories as `sub\`). The roundtrip
assertions in `mkerofs_roundtrip_via_cli` look up `/`-separated keys such as
`sub/nested.txt`, so the test failed on Windows even though the EROFS image
created via the CLI and extracted back was correct. On Linux the separator
is already `/`, so the test passed there, masking the platform assumption.

### Fix

In `crates/dna-cli/src/cmds/mkerofs.rs`, `collect()` now normalizes the
relative path before using it as a map key: it iterates
`Path::components()` of the stripped relative path and joins the components
with `/`. This yields `/`-separated keys (`sub/nested.txt`, `sub/`,
`link:link`, …) on every platform — a no-op equivalent on Unix and correct
on Windows. No assertions were weakened or removed; the roundtrip still
checks file contents for `hello.txt`, `sub/nested.txt`, `empty`, `big.bin`
(compressed path), and the Unix-only symlink entry.

### Verification

- Windows: targeted test
  `cargo test -p dna-cli cmds::mkerofs::tests::mkerofs_roundtrip_via_cli -- --exact`
  and the full `dna-cli` suite `cargo test -p dna-cli`.
- Linux: targeted test
  `cargo test -p dna-cli cmds::mkerofs::tests::mkerofs_roundtrip_via_cli -- --exact`
  (normalization is identity-equivalent there, so existing assertions are
  unchanged).
- Workspace: `cargo build --workspace` and `cargo test --workspace` must pass.
- 2026-12-12 03:37 fix-windows-mkerofs-test done in 1 round(s) by bailu-2.9-preview: Normalize paths in mkerofs roundtrip test
