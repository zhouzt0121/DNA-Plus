//! # DNA+ plugin interface (API v1)
//!
//! This module is the *only* plugin extension point for DNA+ v1.
//!
//! ## Design summary
//!
//! - A plugin is an in-process Rust implementation of [`DnaPlugin`],
//!   compiled into `dna` or into a library that already depends on
//!   `dna-core` and is reviewed/audited like first-party code.
//! - There is **no** dynamic loading: no `dlopen`, no `.so`/`.dll`
//!   loading, no filesystem discovery, no `PATH` lookup, no execution
//!   of scripts/binaries found on disk, and no environment-variable
//!   driven loading (`DNA_PLUGIN_PATH` and friends are ignored).
//! - [`discover`] therefore always returns an empty registry in v1.
//!   Registration is explicit and compile-time: call
//!   [`PluginRegistry::register`] (or build the registry via
//!   [`default_registry`] and register there) from trusted code.
//! - [`load_external`] exists only to make the restriction explicit
//!   and testable: it always fails with [`DnaError::Unsupported`].
//!
//! ## Discovery
//!
//! 1. Built-in commands are *not* plugins; they are reserved names
//!    (see [`RESERVED_COMMANDS`]) and always take precedence.
//! 2. Plugins are discovered solely by being registered in a
//!    [`PluginRegistry`] by trusted, compiled-in code.
//! 3. `dna plugins` lists the registered plugins (empty in the
//!    stock build). `dna plugin list|info <name>|run <name> [args]`
//!    manages/inspects/invokes them explicitly.
//! 4. A plugin may also be invoked directly as `dna <name> [args]`
//!    when no built-in command matches.
//!
//! ## Invocation
//!
//! [`DnaPlugin::run`] receives `args` in the same shape as built-in
//! subcommands in `dna-cli`: `args[0]` is the plugin/command name,
//! followed by user arguments. It returns a process exit code.
//! Errors are reported as [`crate::Result`] / [`DnaError`].
//!
//! ## Restrictions (enforced by [`PluginRegistry::register`])
//!
//! - Name must match `[a-z][a-z0-9_-]{0,31}` (1–32 chars, lowercase).
//! - Name must not collide with a reserved built-in command or alias.
//! - Name must be unique within a registry.
//! - [`PluginManifest::api_version`] must equal [`PLUGIN_API_VERSION`].
//! - Plugins are `Send + Sync` so a registry can be shared, but they
//!   run with the full privileges of the `dna` process — that is why
//!   v1 only accepts compile-time, reviewed code. Do not register
//!   untrusted code.
//!
//! ## Adding a plugin (trusted, compile-time only)
//!
//! ```ignore
//! struct Hello;
//! impl dna_core::plugin::DnaPlugin for Hello {
//!     fn manifest(&self) -> dna_core::plugin::PluginManifest {
//!         dna_core::plugin::PluginManifest::new(
//!             "hello", "prints a greeting", env!("CARGO_PKG_VERSION"))
//!     }
//!     fn run(&self, _args: &[String]) -> dna_core::Result<i32> { Ok(0) }
//! }
//! let mut reg = dna_core::plugin::default_registry();
//! reg.register(std::sync::Arc::new(Hello))?;
//! ```

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use crate::{DnaError, Result};

/// Current plugin API version. Registries reject any other version.
pub const PLUGIN_API_VERSION: u32 = 1;

/// Built-in command names (including aliases and meta-commands) that
/// plugins may never shadow.
pub const RESERVED_COMMANDS: &[&str] = &[
    "zstd",
    "unzip",
    "gettype",
    "getsize",
    "fspatch",
    "extract",
    "repack_boot",
    "sdat2img",
    "dat-br",
    "dat_br",
    "datbr",
    "mke2fs",
    "resize2fs",
    "mkerofs",
    "lpunpack",
    "lpmake",
    "img2simg",
    "simg2img",
    "payload",
    "payload-pack",
    "payloadpack",
    "plugins",
    "plugin",
    "help",
    "version",
];

/// Returns true if `name` is a reserved built-in command/alias.
pub fn is_reserved_command(name: &str) -> bool {
    RESERVED_COMMANDS.contains(&name)
}

/// Validates a plugin name: `[a-z][a-z0-9_-]{0,31}` and not reserved.
pub fn validate_plugin_name(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 32 {
        return Err(DnaError::invalid(format!(
            "invalid plugin name '{name}': must be 1-32 characters"
        )));
    }
    let mut chars = name.chars();
    let first = chars.next().expect("non-empty checked above");
    if !first.is_ascii_lowercase() {
        return Err(DnaError::invalid(format!(
            "invalid plugin name '{name}': must start with a lowercase letter"
        )));
    }
    if !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_') {
        return Err(DnaError::invalid(format!(
            "invalid plugin name '{name}': only [a-z0-9_-] allowed after first character"
        )));
    }
    if is_reserved_command(name) {
        return Err(DnaError::invalid(format!(
            "plugin name '{name}' is reserved for a built-in command"
        )));
    }
    Ok(())
}

/// Static description of a plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginManifest {
    pub name: String,
    pub description: String,
    pub version: String,
    pub api_version: u32,
}

impl PluginManifest {
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        version: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            version: version.into(),
            api_version: PLUGIN_API_VERSION,
        }
    }
}

/// A compile-time-registered DNA+ plugin.
///
/// Implementations run in-process with `dna`'s privileges; only
/// register reviewed, trusted code (see module docs).
pub trait DnaPlugin: Send + Sync {
    fn manifest(&self) -> PluginManifest;

    /// `args[0]` is the plugin name, mirroring built-in subcommands.
    fn run(&self, args: &[String]) -> Result<i32>;
}

/// An explicit, in-memory registry of plugins.
///
/// A fresh registry is empty. Nothing is ever loaded from disk,
/// the environment, or `PATH` in API v1.
#[derive(Default)]
pub struct PluginRegistry {
    plugins: Vec<Arc<dyn DnaPlugin>>,
}

impl fmt::Debug for PluginRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginRegistry")
            .field("plugins", &self.names())
            .finish()
    }
}

impl PluginRegistry {
    pub fn new() -> Self {
        Self { plugins: Vec::new() }
    }

    /// Registers a plugin after validating its manifest.
    pub fn register(&mut self, plugin: Arc<dyn DnaPlugin>) -> Result<()> {
        let manifest = plugin.manifest();
        validate_plugin_name(&manifest.name)?;
        if manifest.api_version != PLUGIN_API_VERSION {
            return Err(DnaError::unsupported(format!(
                "plugin '{}' requires api_version {}, this build provides {}",
                manifest.name, manifest.api_version, PLUGIN_API_VERSION
            )));
        }
        if self
            .plugins
            .iter()
            .any(|p| p.manifest().name == manifest.name)
        {
            return Err(DnaError::invalid(format!(
                "duplicate plugin name '{}'",
                manifest.name
            )));
        }
        self.plugins.push(plugin);
        Ok(())
    }

    pub fn get(&self, name: &str) -> Option<&Arc<dyn DnaPlugin>> {
        self.plugins.iter().find(|p| p.manifest().name == name)
    }

    pub fn manifest(&self, name: &str) -> Option<PluginManifest> {
        self.get(name).map(|p| p.manifest())
    }

    pub fn manifests(&self) -> Vec<PluginManifest> {
        self.plugins.iter().map(|p| p.manifest()).collect()
    }

    pub fn names(&self) -> Vec<String> {
        self.plugins.iter().map(|p| p.manifest().name).collect()
    }

    pub fn len(&self) -> usize {
        self.plugins.len()
    }

    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }

    /// Invokes a registered plugin by name.
    pub fn invoke(&self, name: &str, args: &[String]) -> Result<i32> {
        validate_plugin_name(name)?;
        match self.get(name) {
            Some(plugin) => plugin.run(args),
            None => Err(DnaError::invalid(format!("unknown plugin '{name}'"))),
        }
    }
}

/// The stock registry for this build.
///
/// v1 registers no plugins by default; trusted compiled-in code may
/// call [`PluginRegistry::register`] on the returned registry.
pub fn default_registry() -> PluginRegistry {
    PluginRegistry::new()
}

/// Plugin discovery (API v1): intentionally a no-op.
///
/// Discovery never scans the filesystem, environment variables, or
/// `PATH`, and never loads native code. It returns the stock
/// (empty) registry so callers have one obvious entry point.
pub fn discover() -> PluginRegistry {
    default_registry()
}

/// Loading an external/native plugin is disabled in API v1.
///
/// This always fails; it exists so the restriction is explicit,
/// documented, and testable rather than silently ignored.
pub fn load_external(_path: &Path) -> Result<PluginRegistry> {
    Err(DnaError::unsupported(
        "external/native plugin loading is disabled in plugin API v1; \
         only compile-time-registered Rust plugins are supported",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    struct EchoPlugin {
        calls: Arc<AtomicUsize>,
        last_args: Arc<Mutex<Vec<String>>>,
    }

    impl DnaPlugin for EchoPlugin {
        fn manifest(&self) -> PluginManifest {
            PluginManifest::new("echo-test", "test plugin", "0.1.0")
        }

        fn run(&self, args: &[String]) -> Result<i32> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            *self.last_args.lock().unwrap() = args.to_vec();
            Ok(7)
        }
    }

    struct BadApiPlugin;

    impl DnaPlugin for BadApiPlugin {
        fn manifest(&self) -> PluginManifest {
            PluginManifest {
                name: "bad-api".to_string(),
                description: "wrong api version".to_string(),
                version: "0.1.0".to_string(),
                api_version: PLUGIN_API_VERSION + 1,
            }
        }

        fn run(&self, _args: &[String]) -> Result<i32> {
            Ok(0)
        }
    }

    struct ReservedPlugin;

    impl DnaPlugin for ReservedPlugin {
        fn manifest(&self) -> PluginManifest {
            PluginManifest::new("gettype", "shadows a built-in", "0.1.0")
        }

        fn run(&self, _args: &[String]) -> Result<i32> {
            Ok(0)
        }
    }

    fn echo() -> (
        Arc<dyn DnaPlugin>,
        Arc<AtomicUsize>,
        Arc<Mutex<Vec<String>>>,
    ) {
        let calls = Arc::new(AtomicUsize::new(0));
        let last_args = Arc::new(Mutex::new(Vec::new()));
        let plugin: Arc<dyn DnaPlugin> = Arc::new(EchoPlugin {
            calls: calls.clone(),
            last_args: last_args.clone(),
        });
        (plugin, calls, last_args)
    }

    #[test]
    fn valid_names_accepted() {
        for name in ["a", "hello", "my-plugin_1", "a123", &"a".repeat(32)] {
            assert!(validate_plugin_name(name).is_ok(), "{name}");
        }
    }

    #[test]
    fn invalid_names_rejected() {
        for name in [
            "",
            "Hello",
            "1abc",
            "-abc",
            "a b",
            "a/b",
            "a.b",
            "a\\b",
            &"a".repeat(33),
        ] {
            assert!(validate_plugin_name(name).is_err(), "{name:?}");
        }
    }

    #[test]
    fn reserved_names_rejected() {
        for name in [
            "gettype",
            "plugins",
            "plugin",
            "help",
            "zstd",
            "payload-pack",
        ] {
            assert!(is_reserved_command(name), "{name}");
            assert!(validate_plugin_name(name).is_err(), "{name}");
        }
    }

    #[test]
    fn register_and_invoke() {
        let (plugin, calls, last_args) = echo();
        let mut reg = PluginRegistry::new();
        reg.register(plugin).unwrap();
        assert_eq!(reg.len(), 1);
        assert_eq!(reg.names(), vec!["echo-test".to_string()]);
        assert_eq!(
            reg.manifest("echo-test").unwrap().api_version,
            PLUGIN_API_VERSION
        );

        let args = vec!["echo-test".to_string(), "hi".to_string()];
        assert_eq!(reg.invoke("echo-test", &args).unwrap(), 7);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(*last_args.lock().unwrap(), args);
    }

    #[test]
    fn duplicate_registration_rejected() {
        let (p1, _, _) = echo();
        let (p2, _, _) = echo();
        let mut reg = PluginRegistry::new();
        reg.register(p1).unwrap();
        assert!(reg.register(p2).is_err());
        assert_eq!(reg.len(), 1);
    }

    #[test]
    fn wrong_api_version_rejected() {
        let mut reg = PluginRegistry::new();
        let err = reg.register(Arc::new(BadApiPlugin)).unwrap_err();
        assert!(matches!(err, DnaError::Unsupported(_)), "{err:?}");
    }

    #[test]
    fn reserved_plugin_registration_rejected() {
        let mut reg = PluginRegistry::new();
        assert!(reg.register(Arc::new(ReservedPlugin)).is_err());
        assert!(reg.is_empty());
    }

    #[test]
    fn invoke_unknown_plugin_fails() {
        let reg = PluginRegistry::new();
        let args = vec!["nope".to_string()];
        assert!(reg.invoke("nope", &args).is_err());
        assert!(reg.invoke("Bad Name", &args).is_err());
    }

    #[test]
    fn discovery_and_external_loading_are_disabled() {
        assert!(discover().is_empty());
        assert!(default_registry().is_empty());

        let err = load_external(Path::new("/tmp/evil.so")).unwrap_err();
        assert!(matches!(err, DnaError::Unsupported(_)), "{err:?}");

        let err = load_external(Path::new("some/plugin")).unwrap_err();
        assert!(matches!(err, DnaError::Unsupported(_)), "{err:?}");
    }
}
