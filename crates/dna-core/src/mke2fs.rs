//! `dna mke2fs` core: scan a host directory with Android fs_config /
//! SELinux semantics (`fstree`) and write an ext4 image with the pure-Rust
//! writer (`ext4::writer`), optionally converting the result to Android
//! sparse format.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::ext4::writer::{plan_blocks_needed, write_image, Geometry, WriteOptions, WriteStats};
use crate::{DnaError, Result};

#[derive(Debug, Clone)]
pub struct Mke2fsOptions {
    pub block_size: u32,
    pub inode_size: u16,
    pub inodes_count: Option<u32>,
    pub inode_ratio: u32,
    pub reserved_percent: f64,
    /// Explicit block count; 0 = auto-size from the scanned tree.
    pub blocks_count: u64,
    /// Explicit image size in bytes (takes precedence over `blocks_count`).
    pub size_bytes: Option<u64>,
    pub label: String,
    pub uuid: Option<[u8; 16]>,
    pub hash_seed: Option<[u8; 16]>,
    pub timestamp: Option<u64>,
    pub last_mounted: String,
    // Android metadata (forwarded to `fstree::scan`).
    pub mount_point: String,
    pub fs_config: Option<PathBuf>,
    pub file_contexts: Option<PathBuf>,
    pub all_root: bool,
    pub force_uid: Option<u32>,
    pub force_gid: Option<u32>,
    pub uid_offset: u32,
    pub gid_offset: u32,
    pub exclude_paths: Vec<String>,
    pub exclude_regex: Vec<String>,
    pub sparse: bool,
    pub share_dup: bool,
    pub lost_found_mode: u32,
    pub lost_found_uid: u32,
    pub lost_found_gid: u32,
    pub lost_found_xattrs: Vec<(String, Vec<u8>)>,
}

impl Default for Mke2fsOptions {
    fn default() -> Self {
        Mke2fsOptions {
            block_size: 4096,
            inode_size: 256,
            inodes_count: None,
            inode_ratio: 16384,
            reserved_percent: 0.0,
            blocks_count: 0,
            size_bytes: None,
            label: String::new(),
            uuid: None,
            hash_seed: None,
            timestamp: None,
            last_mounted: "/".to_string(),
            mount_point: "/".to_string(),
            fs_config: None,
            file_contexts: None,
            all_root: false,
            force_uid: None,
            force_gid: None,
            uid_offset: 0,
            gid_offset: 0,
            exclude_paths: Vec::new(),
            exclude_regex: Vec::new(),
            sparse: false,
            share_dup: false,
            lost_found_mode: 0o700,
            lost_found_uid: 0,
            lost_found_gid: 0,
            lost_found_xattrs: Vec::new(),
        }
    }
}

/// Parse a canonical UUID string (`xxxxxxxx-xxxx-...`, hyphens optional).
pub fn parse_uuid(s: &str) -> Result<[u8; 16]> {
    let hex: String = s.chars().filter(|c| *c != '-').collect();
    if hex.len() != 32 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(DnaError::invalid(format!("invalid UUID '{}'", s)));
    }
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)
            .map_err(|_| DnaError::invalid(format!("invalid UUID '{}'", s)))?;
    }
    Ok(out)
}

/// Parse exactly 32 hex chars into 16 bytes (hash seed).
pub fn parse_hex16(s: &str) -> Result<[u8; 16]> { parse_uuid(s) }

fn derive16(tag: &[u8], label: &str, timestamp: u64, src: &Path) -> [u8; 16] {
    let mut h = Sha256::new();
    h.update(tag);
    h.update(label.as_bytes());
    h.update(timestamp.to_le_bytes());
    h.update(src.to_string_lossy().as_bytes());
    let d = h.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&d[..16]);
    out
}

fn to_sparse(raw: &Path, block_size: u32) -> Result<()> {
    let mut name = raw.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".simgtmp");
    let tmp = raw.with_file_name(name);
    let _ = std::fs::remove_file(&tmp);
    // sparse::img2simg signature: (input: &Path, out: &Path, block_size, hole_mode)
    let result = crate::sparse::img2simg(raw, &tmp, block_size, true);
    match result {
        Ok(()) => {
            std::fs::rename(&tmp, raw)?;
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// Build an ext4 image of `src` at `out`. When `opts.sparse` is set the
/// raw image is converted in place to Android sparse format.
pub fn make_image(src: &Path, out: &Path, opts: &Mke2fsOptions) -> Result<WriteStats> {
    let scan_opts = crate::fstree::ScanOptions {
        mount_point: opts.mount_point.clone(),
        fs_config: opts.fs_config.clone(),
        file_contexts: opts.file_contexts.clone(),
        timestamp: opts.timestamp,
        preserve_mtime: false,
        all_root: opts.all_root,
        force_uid: opts.force_uid,
        force_gid: opts.force_gid,
        uid_offset: opts.uid_offset,
        gid_offset: opts.gid_offset,
        exclude_paths: opts.exclude_paths.clone(),
        exclude_regex: opts.exclude_regex.clone(),
    };
    let (tree, _report) = crate::fstree::scan(src, &scan_opts)?;

    let timestamp = opts.timestamp.unwrap_or_else(|| {
        let t = tree.root().mtime;
        if t == 0 { 1700000000 } else { t }
    });
    let blocks_count = match opts.size_bytes {
        Some(n) => n.div_ceil(opts.block_size.max(1) as u64),
        None if opts.blocks_count > 0 => opts.blocks_count,
        None => plan_blocks_needed(&tree, opts.block_size, opts.inode_size),
    };
    let uuid = opts.uuid.unwrap_or_else(|| derive16(b"dna-mke2fs-uuid", &opts.label, timestamp, src));
    let hash_seed = opts.hash_seed.unwrap_or_else(|| derive16(b"dna-mke2fs-seed", &opts.label, timestamp, src));

    let write_opts = WriteOptions {
        geometry: Geometry {
            block_size: opts.block_size,
            blocks_count,
            inode_size: opts.inode_size,
            inodes_count: opts.inodes_count,
            inode_ratio: opts.inode_ratio,
            reserved_percent: opts.reserved_percent,
        },
        label: opts.label.clone(),
        last_mounted: opts.last_mounted.clone(),
        uuid,
        hash_seed,
        timestamp,
        share_dup: opts.share_dup,
        lost_found_mode: opts.lost_found_mode,
        lost_found_uid: opts.lost_found_uid,
        lost_found_gid: opts.lost_found_gid,
        lost_found_xattrs: opts.lost_found_xattrs.clone(),
    };
    let stats = write_image(&tree, out, &write_opts)?;
    if opts.sparse {
        to_sparse(out, opts.block_size)?;
    }
    Ok(stats)
}

/// Alias matching the subcommand name.
pub fn mke2fs(src: &Path, out: &Path, opts: &Mke2fsOptions) -> Result<WriteStats> {
    make_image(src, out, opts)
}
