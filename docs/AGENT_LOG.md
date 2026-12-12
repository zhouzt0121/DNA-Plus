# Agent Log

## plugin-system — minimal secure plugin interface (API v1)

### Task
Design and implement a minimal, documented plugin interface for
DNA+ CLI extensions: secure and testable first version, no loading
of arbitrary native code and no execution of untrusted plugins.

### Design decisions
- New module `crates/dna-core/src/plugin.rs` defines the whole v1
  surface: `DnaPlugin` trait (`manifest()` + `run(args) -> Result<i32>`),
  `PluginManifest` (name/description/version/api_version),
  `PLUGIN_API_VERSION = 1`, `PluginRegistry`, `validate_plugin_name`,
  `RESERVED_COMMANDS`, `default_registry()`, `discover()`,
  `load_external()`. Re-exported from `dna-core` (`lib.rs`).
- **Discovery**: compile-time registration only. `discover()` and
  `default_registry()` return an empty registry; nothing is scanned
  on the filesystem, in environment variables, or in `PATH`, and no
  `.so`/`.dll`/script is ever loaded or executed. `load_external()`
  always returns `DnaError::Unsupported`, making the restriction
  explicit and testable.
- **Invocation**: CLI adds `dna plugins` (list),
  `dna plugin list|info <name>|run <name> [args...]`, and direct
  dispatch `dna <plugin-name> [args...]` as a fallback after all
  built-in commands. Plugin `run` receives `args[0]` = plugin name,
  mirroring built-in subcommands, and returns an exit code.
- **Restrictions** (enforced at registration): name must match
  `[a-z][a-z0-9_-]{0,31}`, must not shadow any reserved built-in
  command/alias (incl. `plugin`/`plugins`/`help`/`version`), must be
  unique in the registry, and `api_version` must equal
  `PLUGIN_API_VERSION`. Plugins are `Send + Sync` but run in-process
  with `dna`'s privileges, hence compile-time/reviewed code only.
- Full documentation (discovery/invocation/restrictions/how to add a
  plugin) lives in the module docs of `crates/dna-core/src/plugin.rs`.
- `Cargo.toml`: no new dependencies (documented why).

### Files changed
- `crates/dna-core/src/plugin.rs` (new)
- `crates/dna-core/src/lib.rs` (register module, re-export API)
- `crates/dna-cli/src/main.rs` (`plugins`/`plugin` commands, dispatch fallback, usage entries)
- `Cargo.toml` (comment only, no dependency changes)
- `docs/AGENT_LOG.md` (this entry)

### Tests added (in `plugin.rs`)
- Valid names accepted; invalid names (empty, uppercase, leading
  digit/`-`, spaces, `/`, `.`, `\`, >32 chars) rejected.
- Reserved built-in names rejected at validation and registration.
- Register + invoke round-trip (exit code and received args checked).
- Duplicate registration and wrong `api_version` rejected.
- Unknown/invalid plugin invocation fails.
- `discover()`/`default_registry()` are empty and `load_external()`
  always returns `Unsupported`.

### Round 1 correction
- Fixed both `E0277` test compilation errors by adding a manual
  `Debug` implementation for `PluginRegistry`. A derived implementation
  is impossible because `Arc<dyn DnaPlugin>` does not require `Debug`;
  the manual implementation formats only the registered plugin names.
- `Result::unwrap_err()` in the external-loading tests now satisfies
  its `T: Debug` bound without weakening those tests.
- The remaining compiler warnings reported by the round are in
  pre-existing, unrelated modules and were not changed by this task.

### Verification
- `cargo test -p dna-core plugin`
- `cargo build --workspace`
- `cargo test --workspace`
- Manual: `dna plugins` prints "no plugins registered ...";
  `dna plugin run nope` exits 1; built-in commands unchanged.
- 2026-12-12 05:58 plugin-system done in 2 round(s) by bailu-2.9-preview: Design and implement a minimal plugin interface
- 2026-12-12 06:26 terminal-ui FAILED after 6 rounds: Add an interactive CLI terminal mode
