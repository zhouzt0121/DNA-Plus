//! `dna mkerofs` core: scan a source tree with [`crate::fstree`] and
//! write an EROFS image with [`crate::erofs::writer`].
//!
//! Option semantics mirror mkfs.erofs as used by dna-tools:
//! `-z <alg>[,level]`, `-C <pcluster bytes>`, `--fs-config-file`,
//! `--file-contexts`, `--mount-point`, `-T <timestamp>`, `-U <uuid>`
//! and `-x <xattr level>`.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::erofs::writer::{Compression, WriteStats, WriterOptions};
use crate::fstree::{scan, ScanOptions};
use crate::{DnaError, Result};

pub use crate::erofs::writer::Compression as ErofsCompression;
pub use crate::erofs::writer::WriteStats as ErofsWriteStats;

/// Compression algorithms (erofs on-disk ids, see `crate::erofs`).
pub const ALG_LZ4: u8 = crate::erofs::COMPR_ALG_LZ4;
pub const ALG_LZMA: u8 = crate::erofs::COMPR_ALG_LZMA;
pub const ALG_DEFLATE: u8 = crate::erofs::COMPR_ALG_DEFLATE;
pub const ALG_ZSTD: u8 = crate::erofs::COMPR_ALG_ZSTD;

#[derive(Debug, Clone, Default)]
pub struct MkerofsOptions {
    /// `-z lz4|lz4hc|lzma|deflate|zstd[,level]`
    pub compression: Option<Compression>,
    /// `-C <pcluster bytes>`
    pub pcluster_bytes: Option<u32>,
    /// `--fs-config-file`
    pub fs_config_file: Option<PathBuf>,
    /// `--file-contexts`
    pub file_contexts: Option<PathBuf>,
    /// `--mount-point` (default `/`)
    pub mount_point: Option<String>,
    /// `-T <timestamp>`
    pub timestamp: Option<u64>,
    /// `-U <uuid>`
    pub uuid: Option<[u8; 16]>,
    /// `-x <xattr level>`; `Some(0)` drops all xattrs, otherwise kept.
    pub xattr_level: Option<u32>,
    /// Block size in bytes (default 4096).
    pub block_size: u32,
    /// Volume label (`-L`), truncated to 16 bytes by the writer.
    pub volume_name: Option<String>,
}

/// Alias matching the naming used by some callers.
pub type Options = MkerofsOptions;

impl MkerofsOptions {
    pub fn new() -> Self {
        MkerofsOptions {
            block_size: 4096,
            ..Default::default()
        }
    }
}

/// Parse a mkfs.erofs `-z` argument:
/// `lz4`, `lz4hc`, `lzma`, `deflate` or `zstd`, each optionally
/// followed by `,level`. `none` / empty means no compression.
///
/// `lz4hc` maps to the LZ4 algorithm with a high-compression level
/// (default 9, the LZ4HC default) when no explicit level is given.
pub fn parse_compression(spec: &str) -> Result<Option<Compression>> {
    let spec = spec.trim();
    if spec.is_empty() || spec.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    let (name, level_str) = match spec.split_once(',') {
        Some((n, l)) => (n.trim(), Some(l.trim())),
        None => (spec, None),
    };
    let level: Option<i32> = match level_str {
        None => None,
        Some("") => None,
        Some(l) => Some(
            l.parse::<i32>()
                .map_err(|_| DnaError::invalid(format!("bad compression level '{l}'")))?,
        ),
    };
    let lower = name.to_ascii_lowercase();
    let (alg, level) = match lower.as_str() {
        "lz4" => (ALG_LZ4, level),
        "lz4hc" => (ALG_LZ4, Some(level.unwrap_or(9))),
        "lzma" => (ALG_LZMA, level),
        "deflate" => (ALG_DEFLATE, level),
        "zstd" => (ALG_ZSTD, level),
        _ => {
            return Err(DnaError::invalid(format!(
                "unsupported erofs compression '{name}' (expected lz4, lz4hc, lzma, deflate or zstd)"
            )))
        }
    };
    Ok(Some(Compression {
        alg,
        level,
        max_pcluster_blocks: 0,
    }))
}

/// Parse a `-U` uuid: canonical `8-4-4-4-12` hex form or 32 hex chars.
pub fn parse_uuid(s: &str) -> Result<[u8; 16]> {
    let s = s.trim();
    let hex: String = if s.len() == 36 {
        let b = s.as_bytes();
        if b[8] != b'-' || b[13] != b'-' || b[18] != b'-' || b[23] != b'-' {
            return Err(DnaError::invalid(format!("bad uuid '{s}'")));
        }
        s.chars().filter(|c| *c != '-').collect()
    } else {
        s.to_string()
    };
    if hex.len() != 32 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(DnaError::invalid(format!("bad uuid '{s}'")));
    }
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)
            .map_err(|_| DnaError::invalid(format!("bad uuid '{s}'")))?;
    }
    Ok(out)
}

fn random_uuid() -> [u8; 16] {
    let mut out = [0u8; 16];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        if f.read_exact(&mut out).is_ok() {
            return out;
        }
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut x = nanos ^ ((std::process::id() as u64) << 32) ^ 0x9E37_79B9_7F4A_7C15;
    for byte in out.iter_mut() {
        // xorshift64*
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        *byte = (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as u8;
    }
    out
}

fn now_secs_nanos() -> (u64, u32) {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs(), d.subsec_nanos()),
        Err(_) => (0, 0),
    }
}

/// Build an EROFS image at `output` from the source directory `source`.
pub fn make_erofs(source: &Path, output: &Path, opts: &MkerofsOptions) -> Result<WriteStats> {
    let block_size = if opts.block_size == 0 {
        4096
    } else {
        opts.block_size
    };
    if !block_size.is_power_of_two() || block_size < 1024 {
        return Err(DnaError::invalid(format!(
            "bad block size {block_size} (must be a power of two >= 1024)"
        )));
    }
    if let Some(b) = opts.pcluster_bytes {
        if b == 0 {
            return Err(DnaError::invalid("pcluster size (-C) must not be 0"));
        }
    }

    let compression: Option<Compression> = opts.compression.map(|mut c| {
        if let Some(bytes) = opts.pcluster_bytes {
            c.max_pcluster_blocks =
                ((bytes as u64 + block_size as u64 - 1) / block_size as u64).max(1) as u32;
        }
        c
    });

    let scan_opts = ScanOptions {
        mount_point: opts
            .mount_point
            .clone()
            .unwrap_or_else(|| "/".to_string()),
        fs_config: opts.fs_config_file.clone(),
        file_contexts: opts.file_contexts.clone(),
        timestamp: opts.timestamp,
        preserve_mtime: opts.timestamp.is_none(),
        all_root: false,
        force_uid: None,
        force_gid: None,
        uid_offset: 0,
        gid_offset: 0,
        exclude_paths: Vec::new(),
        exclude_regex: Vec::new(),
    };
    let (mut tree, _report) = scan(source, &scan_opts)?;

    if opts.xattr_level == Some(0) {
        for node in tree.nodes.iter_mut() {
            node.xattrs.clear();
        }
    }

    let (build_time, build_time_nsec, use_source_mtime) = match opts.timestamp {
        Some(t) => (t, 0u32, false),
        None => {
            let (s, ns) = now_secs_nanos();
            (s, ns, true)
        }
    };

    let writer_opts = WriterOptions {
        block_size,
        build_time,
        build_time_nsec,
        uuid: opts.uuid.unwrap_or_else(random_uuid),
        volume_name: opts.volume_name.clone().unwrap_or_default(),
        inline_data: true,
        force_extended: false,
        force_compact: false,
        compression,
        use_source_mtime,
    };

    crate::erofs::writer::write_image(&tree, output, &writer_opts)
}

/// Alias for [`make_erofs`].
pub fn mkerofs(source: &Path, output: &Path, opts: &MkerofsOptions) -> Result<WriteStats> {
    make_erofs(source, output, opts)
}

/// Alias for [`make_erofs`].
pub fn build_erofs(source: &Path, output: &Path, opts: &MkerofsOptions) -> Result<WriteStats> {
    make_erofs(source, output, opts)
}

/// Alias for [`make_erofs`].
pub fn create_erofs(source: &Path, output: &Path, opts: &MkerofsOptions) -> Result<WriteStats> {
    make_erofs(source, output, opts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_compression_variants() {
        let c = parse_compression("lz4").unwrap().unwrap();
        assert_eq!(c.alg, ALG_LZ4);
        assert_eq!(c.level, None);

        let c = parse_compression("lz4hc").unwrap().unwrap();
        assert_eq!(c.alg, ALG_LZ4);
        assert_eq!(c.level, Some(9));

        let c = parse_compression("lz4hc,12").unwrap().unwrap();
        assert_eq!(c.level, Some(12));

        let c = parse_compression("zstd,19").unwrap().unwrap();
        assert_eq!(c.alg, ALG_ZSTD);
        assert_eq!(c.level, Some(19));

        assert_eq!(parse_compression("lzma").unwrap().unwrap().alg, ALG_LZMA);
        assert_eq!(parse_compression("deflate").unwrap().unwrap().alg, ALG_DEFLATE);
        assert!(parse_compression("none").unwrap().is_none());
        assert!(parse_compression("").unwrap().is_none());
        assert!(parse_compression("brotli").is_err());
        assert!(parse_compression("zstd,abc").is_err());
    }

    #[test]
    fn parse_uuid_variants() {
        let u = parse_uuid("12345678-9abc-def0-1234-56789abcdef0").unwrap();
        assert_eq!(u[0], 0x12);
        assert_eq!(u[15], 0xf0);
        assert_eq!(parse_uuid("123456789abcdef0123456789abcdef0").unwrap(), u);
        assert!(parse_uuid("not-a-uuid").is_err());
        assert!(parse_uuid("1234").is_err());
    }

    #[test]
    fn make_erofs_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("hello.txt"), b"hello erofs").unwrap();
        std::fs::write(src.join("sub/nested.txt"), b"nested").unwrap();
        let mut big = Vec::new();
        while big.len() < 64 * 1024 {
            big.extend_from_slice(b"compressible-pattern-0123456789");
        }
        big.truncate(64 * 1024);
        std::fs::write(src.join("big.bin"), &big).unwrap();

        let img = dir.path().join("test.img");
        let opts = MkerofsOptions {
            compression: parse_compression("lz4").unwrap(),
            pcluster_bytes: Some(65536),
            timestamp: Some(1_700_000_000),
            uuid: parse_uuid("12345678-9abc-def0-1234-56789abcdef0").ok(),
            ..Default::default()
        };
        let stats = make_erofs(&src, &img, &opts).unwrap();
        assert!(stats.inodes >= 4);
        assert!(stats.blocks >= 2);
        assert!(img.is_file());

        let outdir = dir.path().join("out");
        std::fs::create_dir_all(&outdir).unwrap();
        crate::erofs::extract::extract(&img, &outdir).unwrap();
        let root = outdir.join("test");
        assert_eq!(std::fs::read(root.join("hello.txt")).unwrap(), b"hello erofs");
        assert_eq!(std::fs::read(root.join("sub/nested.txt")).unwrap(), b"nested");
        assert_eq!(std::fs::read(root.join("big.bin")).unwrap(), big);
    }
}
