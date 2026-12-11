//! OTA payload dumper.
//!
//! **Stub:** the public API is defined so that callers (CLI and JNI) compile
//! and link today, but no payload parsing/extraction is implemented yet.
//! Both entry points return [`DnaError::unsupported`].

use std::path::{Path, PathBuf};

use crate::{DnaError, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionInfo {
    pub name: String,
    pub size: u64,
    pub ops: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PayloadInfo {
    pub version: u64,
    pub block_size: u32,
    pub partitions: Vec<PartitionInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractOptions {
    pub out_dir: PathBuf,
    pub partitions: Vec<String>,
    pub threads: usize,
    pub verify: bool,
}

/// `(partition, done_ops, total_ops)`
pub type ProgressFn<'a> = &'a (dyn Fn(&str, u64, u64) + Sync);

/// Stub: payload inspection is not implemented yet in DNA+.
///
/// # Errors
/// Always returns [`DnaError::unsupported`].
pub fn open_info(path: &Path) -> Result<PayloadInfo> {
    let _ = path;
    Err(DnaError::unsupported(
        "payload: not implemented yet in DNA+",
    ))
}

/// Stub: payload extraction is not implemented yet in DNA+.
///
/// # Errors
/// Always returns [`DnaError::unsupported`].
pub fn extract(
    path: &Path,
    opts: &ExtractOptions,
    progress: Option<ProgressFn<'_>>,
) -> Result<()> {
    let _ = (path, opts, progress);
    Err(DnaError::unsupported(
        "payload: not implemented yet in DNA+",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stub_returns_unsupported() {
        let err = open_info(Path::new("payload.bin")).unwrap_err();
        assert!(
            matches!(err, DnaError::Unsupported(ref msg) if msg.contains("not implemented")),
            "unexpected error: {err:?}"
        );

        let opts = ExtractOptions {
            out_dir: PathBuf::from("out"),
            partitions: Vec::new(),
            threads: 1,
            verify: false,
        };
        let err = extract(Path::new("payload.bin"), &opts, None).unwrap_err();
        assert!(
            matches!(err, DnaError::Unsupported(ref msg) if msg.contains("not implemented")),
            "unexpected error: {err:?}"
        );
    }
}
