//! On-disk EROFS structures shared by the reader (and the future writer).
//!
//! All structures are little-endian and packed exactly as on disk.

pub mod decompress;
pub mod extract;
pub mod reader;
pub mod zmap;
pub mod zcompress;
pub mod writer;

use crate::{DnaError, Result};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

pub const EROFS_SUPER_OFFSET: usize = 1024;
pub const EROFS_MAGIC: u32 = 0xE0F5_E1E2;
pub const EROFS_SUPER_BLOCK_SIZE: usize = 128;
pub const EROFS_INODE_COMPACT_SIZE: usize = 32;
pub const EROFS_INODE_EXTENDED_SIZE: usize = 64;
pub const EROFS_DIRENT_SIZE: usize = 12;
pub const EROFS_XATTR_IBODY_HEADER_SIZE: usize = 12;
pub const EROFS_XATTR_ENTRY_HEADER_SIZE: usize = 4;
pub const Z_EROFS_MAP_HEADER_SIZE: usize = 8;
pub const Z_EROFS_LCLUSTER_INDEX_SIZE: usize = 8;
pub const EROFS_NULL_ADDR: u32 = 0xFFFF_FFFF;

/// feature_compat bits
pub const SB_CHKSUM: u32 = 0x0000_0001;
pub const SB_AVAILABLE_COMPR_ALGS: u32 = 0x0000_0002;

/// feature_incompat bits
pub const INCOMPAT_ZERO_PADDING: u32 = 0x0000_0001;
pub const INCOMPAT_LZ4_0PADDING: u32 = 0x0000_0001;
pub const INCOMPAT_COMPR_CFGS: u32 = 0x0000_0002;
pub const INCOMPAT_BIG_PCLUSTER: u32 = 0x0000_0002;
pub const INCOMPAT_CHUNKED_FILE: u32 = 0x0000_0004;
pub const INCOMPAT_DEVICE_TABLE: u32 = 0x0000_0008;
pub const INCOMPAT_COMPR_HEAD2: u32 = 0x0000_0008;
pub const INCOMPAT_ZTAILPACKING: u32 = 0x0000_0010;
pub const INCOMPAT_FRAGMENTS: u32 = 0x0000_0020;
pub const INCOMPAT_DEDUPE: u32 = 0x0000_0020;
pub const INCOMPAT_XATTR_PREFIXES: u32 = 0x0000_0040;

/// inode format: bit0 version (0 compact, 1 extended), bits1..3 data layout
pub const EROFS_INODE_VERSION_BIT: u8 = 0x01;
pub const EROFS_INODE_LAYOUT_SHIFT: u8 = 1;
pub const EROFS_INODE_LAYOUT_MASK: u8 = 0x07;

pub const INODE_FLAT_PLAIN: u8 = 0;
pub const INODE_COMPRESSED_FULL: u8 = 1;
pub const INODE_FLAT_INLINE: u8 = 2;
pub const INODE_COMPRESSED_COMPACT: u8 = 3;
pub const INODE_CHUNK_BASED: u8 = 4;

// Friendly aliases matching the task / kernel names.
pub const FLAT_PLAIN: u8 = INODE_FLAT_PLAIN;
pub const COMPRESSED_FULL: u8 = INODE_COMPRESSED_FULL;
pub const FLAT_INLINE: u8 = INODE_FLAT_INLINE;
pub const COMPRESSED_COMPACT: u8 = INODE_COMPRESSED_COMPACT;
pub const CHUNK_BASED: u8 = INODE_CHUNK_BASED;

pub fn inode_datalayout(format: u8) -> u8 {
    (format >> EROFS_INODE_LAYOUT_SHIFT) & EROFS_INODE_LAYOUT_MASK
}
pub fn inode_is_extended(format: u8) -> bool {
    format & EROFS_INODE_VERSION_BIT != 0
}
pub fn make_inode_format(extended: bool, datalayout: u8) -> u8 {
    ((datalayout & EROFS_INODE_LAYOUT_MASK) << EROFS_INODE_LAYOUT_SHIFT)
        | if extended { 1 } else { 0 }
}

/// dirent file types (erofs on-disk values, EROFS_FT_UNKNOWN=0)
pub const EROFS_FT_UNKNOWN: u8 = 0;
pub const EROFS_FT_REG_FILE: u8 = 1;
pub const EROFS_FT_DIR: u8 = 2;
pub const EROFS_FT_SYMLINK: u8 = 3;
pub const EROFS_FT_CHRDEV: u8 = 4;
pub const EROFS_FT_BLKDEV: u8 = 5;
pub const EROFS_FT_FIFO: u8 = 6;
pub const EROFS_FT_SOCK: u8 = 7;

/// xattr name indexes
pub const XATTR_NAME_INDEX_USER: u8 = 1;
pub const XATTR_NAME_INDEX_POSIX_ACL_ACCESS: u8 = 2;
pub const XATTR_NAME_INDEX_POSIX_ACL_DEFAULT: u8 = 3;
pub const XATTR_NAME_INDEX_TRUSTED: u8 = 4;
pub const XATTR_NAME_INDEX_LUSTRE: u8 = 5;
pub const XATTR_NAME_INDEX_SECURITY: u8 = 6;
pub const XATTR_NAME_INDEX_LONG_PREFIX_FLAG: u8 = 0x80;

pub fn xattr_name_prefix(index: u8) -> Option<&'static str> {
    match index {
        XATTR_NAME_INDEX_USER => Some("user."),
        XATTR_NAME_INDEX_POSIX_ACL_ACCESS => Some("system.posix_acl_access"),
        XATTR_NAME_INDEX_POSIX_ACL_DEFAULT => Some("system.posix_acl_default"),
        XATTR_NAME_INDEX_TRUSTED => Some("trusted."),
        XATTR_NAME_INDEX_LUSTRE => Some("lustre."),
        XATTR_NAME_INDEX_SECURITY => Some("security."),
        _ => None,
    }
}

/// compression algorithms
pub const COMPR_ALG_LZ4: u8 = 0;
pub const COMPR_ALG_LZMA: u8 = 1;
pub const COMPR_ALG_DEFLATE: u8 = 2;
pub const COMPR_ALG_ZSTD: u8 = 3;
pub const COMPR_ALG_NONE: u8 = 0xFF;

/// z_erofs_map_header h_advise bits
pub const Z_EROFS_ADVISE_COMPACTED_2B: u16 = 0x0001;
pub const Z_EROFS_ADVISE_BIG_PCLUSTER_1: u16 = 0x0002;
pub const Z_EROFS_ADVISE_BIG_PCLUSTER_2: u16 = 0x0004;
pub const Z_EROFS_ADVISE_INLINE_PCLUSTER: u16 = 0x0008;
pub const Z_EROFS_ADVISE_FRAGMENT_PCLUSTER: u16 = 0x0010;
pub const Z_EROFS_ADVISE_INTERLACED_PCLUSTER: u16 = 0x0020;
pub const Z_EROFS_ADVISE_ZERO_PADDING: u16 = 0x0040;
pub const Z_EROFS_ADVISE_FRAGMENT_INODE: u16 = 0x8000;

/// lcluster types (di_advise low bits / compacted pack type bits)
pub const Z_EROFS_LCLUSTER_TYPE_PLAIN: u16 = 0;
pub const Z_EROFS_LCLUSTER_TYPE_HEAD1: u16 = 1;
pub const Z_EROFS_LCLUSTER_TYPE_NONHEAD: u16 = 2;
pub const Z_EROFS_LCLUSTER_TYPE_HEAD2: u16 = 3;
pub const Z_EROFS_LCLUSTER_TYPE_MASK: u16 = 0x3;

/// chunk format bits (in the chunk-info field of a chunk-based inode)
pub const EROFS_CHUNK_FORMAT_INTERLACED: u16 = 0x0001;
pub const EROFS_CHUNK_FORMAT_SIZE_SHIFT: u16 = 2;
pub const EROFS_CHUNK_FORMAT_SIZE_MASK: u16 = 0x001F;

// ---------------------------------------------------------------------------
// Little-endian helpers
// ---------------------------------------------------------------------------

pub(crate) fn rd_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}
pub(crate) fn rd_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
pub(crate) fn rd_u64(b: &[u8], off: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[off..off + 8]);
    u64::from_le_bytes(a)
}
pub(crate) fn wr_u16(b: &mut [u8], off: usize, v: u16) {
    b[off..off + 2].copy_from_slice(&v.to_le_bytes());
}
pub(crate) fn wr_u32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}
pub(crate) fn wr_u64(b: &mut [u8], off: usize, v: u64) {
    b[off..off + 8].copy_from_slice(&v.to_le_bytes());
}
pub(crate) fn check_len(b: &[u8], need: usize, what: &str) -> Result<()> {
    if b.len() < need {
        return Err(DnaError::format(format!(
            "erofs: truncated {what}: need {need} bytes, have {}",
            b.len()
        )));
    }
    Ok(())
}
pub(crate) fn align4(v: usize) -> usize {
    (v + 3) & !3usize
}
pub(crate) fn align4_u64(v: u64) -> u64 {
    (v + 3) & !3u64
}

// ---------------------------------------------------------------------------
// crc32c (Castagnoli), as used by the erofs superblock checksum
// ---------------------------------------------------------------------------

const CRC32C_POLY: u32 = 0x82F6_3B78;

fn crc32c_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    for i in 0..256u32 {
        let mut crc = i;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ CRC32C_POLY
            } else {
                crc >> 1
            };
        }
        table[i as usize] = crc;
    }
    table
}

/// CRC-32C (reflected, poly 0x82F63B78). `seed` is the raw running CRC
/// (callers pass `!0` for a fresh checksum, matching erofs-utils).
pub fn crc32c(seed: u32, data: &[u8]) -> u32 {
    // Build the table once per call site is wasteful; use a static via
    // OnceLock-free const computation through a small cache in a static.
    use std::sync::OnceLock;
    static TABLE: OnceLock<[u32; 256]> = OnceLock::new();
    let table = TABLE.get_or_init(crc32c_table);
    let mut crc = seed;
    for &byte in data {
        let idx = ((crc ^ byte as u32) & 0xFF) as usize;
        crc = (crc >> 8) ^ table[idx];
    }
    crc
}

// ---------------------------------------------------------------------------
// Superblock
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuperBlock {
    pub magic: u32,
    pub checksum: u32,
    pub feature_compat: u32,
    pub blkszbits: u8,
    pub extslots: u8,
    pub root_nid: u16,
    pub inos: u64,
    pub build_time: u64,
    pub build_time_nsec: u32,
    pub blocks: u32,
    pub meta_blkaddr: u32,
    pub xattr_blkaddr: u32,
    pub uuid: [u8; 16],
    pub volume_name: [u8; 16],
    pub feature_incompat: u32,
    /// union: available_compr_algs / lz4_max_distance
    pub u: u16,
    pub extra_devices: u16,
    pub devt_slotoff: u16,
    pub dirblkbits: u8,
    pub xattr_prefix_count: u8,
    pub xattr_prefix_start: u32,
    pub packed_nid: u64,
    pub xattr_filter_reserved: u8,
    pub reserved: [u8; 23],
}

impl Default for SuperBlock {
    fn default() -> Self {
        SuperBlock {
            magic: EROFS_MAGIC,
            checksum: 0,
            feature_compat: 0,
            blkszbits: 12,
            extslots: 0,
            root_nid: 36,
            inos: 0,
            build_time: 0,
            build_time_nsec: 0,
            blocks: 0,
            meta_blkaddr: 0,
            xattr_blkaddr: 0,
            uuid: [0; 16],
            volume_name: [0; 16],
            feature_incompat: 0,
            u: 0,
            extra_devices: 0,
            devt_slotoff: 0,
            dirblkbits: 0,
            xattr_prefix_count: 0,
            xattr_prefix_start: 0,
            packed_nid: 0,
            xattr_filter_reserved: 0,
            reserved: [0; 23],
        }
    }
}

impl SuperBlock {
    pub fn has_sb_chksum(&self) -> bool {
        self.feature_compat & SB_CHKSUM != 0
    }
    pub fn has_compr_cfgs(&self) -> bool {
        self.feature_incompat & INCOMPAT_COMPR_CFGS != 0
    }
    pub fn has_fragments(&self) -> bool {
        self.feature_incompat & INCOMPAT_FRAGMENTS != 0 || self.packed_nid > 0
    }
    pub fn block_size(&self) -> u32 {
        1u32 << self.blkszbits
    }
    pub fn available_compr_algs(&self) -> u16 {
        self.u
    }
    pub fn lz4_max_distance(&self) -> u16 {
        self.u
    }

    pub fn parse(b: &[u8]) -> Result<Self> {
        check_len(b, EROFS_SUPER_BLOCK_SIZE, "superblock")?;
        let magic = rd_u32(b, 0);
        if magic != EROFS_MAGIC {
            return Err(DnaError::format(format!(
                "erofs: bad superblock magic {magic:#010x}"
            )));
        }
        // On-disk layout (erofs_fs.h struct erofs_super_block, 128 bytes):
        // inos le64 at 16, build_time le64 at 24, uuid at 48,
        // volume_name at 64, feature_incompat at 80, u at 84,
        // dirblkbits u8 at 90, xattr_prefix_count u8 at 91,
        // xattr_prefix_start le32 at 92, packed_nid le64 at 96,
        // xattr_filter_reserved u8 at 104, reserved 105..128.
        let mut uuid = [0u8; 16];
        uuid.copy_from_slice(&b[48..64]);
        let mut volume_name = [0u8; 16];
        volume_name.copy_from_slice(&b[64..80]);
        let mut reserved = [0u8; 23];
        reserved.copy_from_slice(&b[105..128]);
        Ok(SuperBlock {
            magic,
            checksum: rd_u32(b, 4),
            feature_compat: rd_u32(b, 8),
            blkszbits: b[12],
            extslots: b[13],
            root_nid: rd_u16(b, 14),
            inos: rd_u64(b, 16),
            build_time: rd_u64(b, 24),
            build_time_nsec: rd_u32(b, 32),
            blocks: rd_u32(b, 36),
            meta_blkaddr: rd_u32(b, 40),
            xattr_blkaddr: rd_u32(b, 44),
            uuid,
            volume_name,
            feature_incompat: rd_u32(b, 80),
            u: rd_u16(b, 84),
            extra_devices: rd_u16(b, 86),
            devt_slotoff: rd_u16(b, 88),
            dirblkbits: b[90],
            xattr_prefix_count: b[91],
            xattr_prefix_start: rd_u32(b, 92),
            packed_nid: rd_u64(b, 96),
            xattr_filter_reserved: b[104],
            reserved,
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = vec![0u8; EROFS_SUPER_BLOCK_SIZE];
        wr_u32(&mut b, 0, self.magic);
        wr_u32(&mut b, 4, self.checksum);
        wr_u32(&mut b, 8, self.feature_compat);
        b[12] = self.blkszbits;
        b[13] = self.extslots;
        wr_u16(&mut b, 14, self.root_nid);
        wr_u64(&mut b, 16, self.inos);
        wr_u64(&mut b, 24, self.build_time);
        wr_u32(&mut b, 32, self.build_time_nsec);
        wr_u32(&mut b, 36, self.blocks);
        wr_u32(&mut b, 40, self.meta_blkaddr);
        wr_u32(&mut b, 44, self.xattr_blkaddr);
        b[48..64].copy_from_slice(&self.uuid);
        b[64..80].copy_from_slice(&self.volume_name);
        wr_u32(&mut b, 80, self.feature_incompat);
        wr_u16(&mut b, 84, self.u);
        wr_u16(&mut b, 86, self.extra_devices);
        wr_u16(&mut b, 88, self.devt_slotoff);
        b[90] = self.dirblkbits;
        b[91] = self.xattr_prefix_count;
        wr_u32(&mut b, 92, self.xattr_prefix_start);
        wr_u64(&mut b, 96, self.packed_nid);
        b[104] = self.xattr_filter_reserved;
        b[105..128].copy_from_slice(&self.reserved);
        b
    }
}

// ---------------------------------------------------------------------------
// Compression config records (present after the superblock when
// INCOMPAT_COMPR_CFGS is set)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ComprCfg {
    pub algorithmtype: u16,
    pub maxdistance: u8,
    pub reserved: u8,
    /// LZMA: dict_size field as stored; LZ4: max_distance.
    pub cfg_u16: u16,
    pub cfg_reserved: u16,
}

impl ComprCfg {
    pub const SIZE: usize = 8;
    pub fn parse(b: &[u8]) -> Result<Self> {
        check_len(b, Self::SIZE, "compression cfg")?;
        Ok(ComprCfg {
            algorithmtype: rd_u16(b, 0),
            maxdistance: b[2],
            reserved: b[3],
            cfg_u16: rd_u16(b, 4),
            cfg_reserved: rd_u16(b, 6),
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = vec![0u8; Self::SIZE];
        wr_u16(&mut b, 0, self.algorithmtype);
        b[2] = self.maxdistance;
        b[3] = self.reserved;
        wr_u16(&mut b, 4, self.cfg_u16);
        wr_u16(&mut b, 6, self.cfg_reserved);
        b
    }
    /// LZMA dictionary size in bytes. erofs-utils stores the dictionary
    /// size shifted: values < 0x4000 are exponents are not used in
    /// practice; mkfs stores (dict_size >> 12) limited fields in some
    /// versions and a plain byte count in others. We interpret values
    /// that look like a raw byte count (>= 4096) directly, small values
    /// as `1 << v` when v is in a plausible exponent range, otherwise
    /// `v << 12` is *not* assumed. Default handled by caller.
    pub fn lzma_dict_size(&self) -> usize {
        let v = self.cfg_u16 as usize;
        if v == 0 {
            8 * 1024 * 1024
        } else if v >= 4096 {
            v
        } else if (10..=30).contains(&v) {
            1usize << v
        } else {
            // erofs-utils: dict_size stored as log2 in some versions,
            // and as (size >> 12) in others; the (size>>12) form for
            // the default 8MiB is 2048. Values <= 8192 that are not
            // exponents are most plausibly size>>12.
            v << 12
        }
    }
    pub fn lz4_max_distance(&self) -> usize {
        self.cfg_u16 as usize
    }
}

// ---------------------------------------------------------------------------
// Inodes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InodeCompact {
    pub xattr_icount: u16,
    pub mode: u16,
    pub nlink: u16,
    pub size_low: u16,
    pub uid: u32,
    pub gid: u32,
    pub mtime: u32,
    pub mtime_nsec: u32,
    /// union: i_rdev / i_size_high
    pub rdev_or_size_high: u16,
    pub format: u8,
    pub reserved: u8,
    /// union: i_compressed_blocks / i_raw_blkaddr / chunk info
    pub compressed_blocks: u32,
}

impl Default for InodeCompact {
    fn default() -> Self {
        InodeCompact {
            xattr_icount: 0,
            mode: 0,
            nlink: 1,
            size_low: 0,
            uid: 0,
            gid: 0,
            mtime: 0,
            mtime_nsec: 0,
            rdev_or_size_high: 0,
            format: 0,
            reserved: 0,
            compressed_blocks: 0,
        }
    }
}

impl InodeCompact {
    // On-disk compact layout (erofs_fs.h): i_format u16@0,
    // i_xattr_icount u16@2, i_mode u16@4, i_nlink u16@6, i_size u32@8,
    // i_mtime u32@12, i_u u32@16, i_ino u32@20, i_uid u16@24,
    // i_gid u16@26, reserved/mtime_nsec u32@28. Field names are kept
    // for API compatibility: `format` holds the low byte of i_format
    // and `reserved` its high byte; `size_low`/`rdev_or_size_high`
    // hold i_size split 16/16; `compressed_blocks` holds i_u;
    // `mtime_nsec` is stored at offset 28.
    pub fn parse(b: &[u8]) -> Result<Self> {
        check_len(b, EROFS_INODE_COMPACT_SIZE, "inode_compact")?;
        let fmt = rd_u16(b, 0);
        let size = rd_u32(b, 8);
        Ok(InodeCompact {
            xattr_icount: rd_u16(b, 2),
            mode: rd_u16(b, 4),
            nlink: rd_u16(b, 6),
            size_low: (size & 0xFFFF) as u16,
            uid: rd_u16(b, 24) as u32,
            gid: rd_u16(b, 26) as u32,
            mtime: rd_u32(b, 12),
            mtime_nsec: rd_u32(b, 28),
            rdev_or_size_high: (size >> 16) as u16,
            format: (fmt & 0xFF) as u8,
            reserved: (fmt >> 8) as u8,
            compressed_blocks: rd_u32(b, 16),
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = vec![0u8; EROFS_INODE_COMPACT_SIZE];
        let fmt = (self.format as u16) | ((self.reserved as u16) << 8);
        wr_u16(&mut b, 0, fmt);
        wr_u16(&mut b, 2, self.xattr_icount);
        wr_u16(&mut b, 4, self.mode);
        wr_u16(&mut b, 6, self.nlink);
        let is_special = matches!(self.mode & 0o170000, 0o020000 | 0o060000);
        let size: u32 = if is_special {
            self.size_low as u32
        } else {
            (self.size_low as u32) | ((self.rdev_or_size_high as u32) << 16)
        };
        wr_u32(&mut b, 8, size);
        wr_u32(&mut b, 12, self.mtime);
        let iu = if is_special && self.compressed_blocks == 0 {
            self.rdev_or_size_high as u32
        } else {
            self.compressed_blocks
        };
        wr_u32(&mut b, 16, iu);
        wr_u32(&mut b, 20, 0); // i_ino (not exposed in this struct)
        wr_u16(&mut b, 24, (self.uid & 0xFFFF) as u16);
        wr_u16(&mut b, 26, (self.gid & 0xFFFF) as u16);
        wr_u32(&mut b, 28, self.mtime_nsec);
        b
    }
    pub fn size(&self) -> u64 {
        self.size_low as u64 | ((self.rdev_or_size_high as u64) << 16)
    }
    pub fn set_size(&mut self, size: u64) {
        self.size_low = (size & 0xFFFF) as u16;
        self.rdev_or_size_high = ((size >> 16) & 0xFFFF) as u16;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InodeExtended {
    pub xattr_icount: u16,
    pub mode: u16,
    pub nlink: u16,
    pub reserved: u16,
    pub size_low: u32,
    pub uid: u32,
    pub gid: u32,
    pub mtime: u64,
    pub mtime_nsec: u64,
    pub rdev: u16,
    pub format: u8,
    pub reserved2: u8,
    pub compressed_blocks: u32,
    pub reserved3: u32,
    pub size_high: u64,
    pub reserved4: [u8; 8],
}

impl Default for InodeExtended {
    fn default() -> Self {
        InodeExtended {
            xattr_icount: 0,
            mode: 0,
            nlink: 1,
            reserved: 0,
            size_low: 0,
            uid: 0,
            gid: 0,
            mtime: 0,
            mtime_nsec: 0,
            rdev: 0,
            format: 0,
            reserved2: 0,
            compressed_blocks: 0,
            reserved3: 0,
            size_high: 0,
            reserved4: [0; 8],
        }
    }
}

impl InodeExtended {
    // On-disk extended layout (erofs_fs.h, evidence nid 46 etc.):
    // i_format u16@0, i_xattr_icount u16@2, i_mode u16@4, i_nb u16@6,
    // i_size u64@8, i_u u32@16, i_ino u32@20, i_uid u32@24,
    // i_gid u32@28, i_mtime u64@32, i_mtime_nsec u32@40,
    // i_nlink u32@44, pad@48..64. Field names/types are kept for API
    // compatibility: `format`/`reserved2` hold i_format low/high
    // bytes, `reserved3` holds i_ino, `compressed_blocks` holds i_u,
    // `rdev` mirrors the low 16 bits of i_u (valid for device files,
    // where i_u is the rdev), `size_high`/`mtime_nsec` are u64 fields
    // of which only the low 32 bits are on disk.
    pub fn parse(b: &[u8]) -> Result<Self> {
        check_len(b, EROFS_INODE_EXTENDED_SIZE, "inode_extended")?;
        let mut reserved4 = [0u8; 8];
        reserved4.copy_from_slice(&b[48..56]);
        let fmt = rd_u16(b, 0);
        let size = rd_u64(b, 8);
        let iu = rd_u32(b, 16);
        Ok(InodeExtended {
            nlink: rd_u32(b, 44) as u16,
            xattr_icount: rd_u16(b, 2),
            mode: rd_u16(b, 4),
            reserved: rd_u16(b, 6),
            size_low: (size & 0xFFFF_FFFF) as u32,
            size_high: size >> 32,
            compressed_blocks: iu,
            reserved3: rd_u32(b, 20),
            uid: rd_u32(b, 24),
            gid: rd_u32(b, 28),
            mtime: rd_u64(b, 32),
            mtime_nsec: rd_u32(b, 40) as u64,
            format: (fmt & 0xFF) as u8,
            reserved2: (fmt >> 8) as u8,
            rdev: (iu & 0xFFFF) as u16,
            reserved4,
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = vec![0u8; EROFS_INODE_EXTENDED_SIZE];
        let fmt = (self.format as u16) | ((self.reserved2 as u16) << 8);
        wr_u16(&mut b, 0, fmt);
        wr_u16(&mut b, 2, self.xattr_icount);
        wr_u16(&mut b, 4, self.mode);
        wr_u16(&mut b, 6, self.reserved);
        let size = (self.size_low as u64) | (self.size_high << 32);
        wr_u64(&mut b, 8, size);
        let iu = if self.compressed_blocks != 0 {
            self.compressed_blocks
        } else {
            self.rdev as u32
        };
        wr_u32(&mut b, 16, iu);
        wr_u32(&mut b, 20, self.reserved3);
        wr_u32(&mut b, 24, self.uid);
        wr_u32(&mut b, 28, self.gid);
        wr_u64(&mut b, 32, self.mtime);
        wr_u32(&mut b, 40, self.mtime_nsec as u32);
        wr_u32(&mut b, 44, self.nlink as u32);
        b[48..56].copy_from_slice(&self.reserved4);
        b
    }
    pub fn size(&self) -> u64 {
        self.size_low as u64 | (self.size_high << 32)
    }
    pub fn set_size(&mut self, size: u64) {
        self.size_low = (size & 0xFFFF_FFFF) as u32;
        self.size_high = size >> 32;
    }
}

// ---------------------------------------------------------------------------
// Dirent
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirent {
    pub nid: u64,
    pub nameoff: u16,
    pub file_type: u8,
    pub reserved: u8,
}

impl Dirent {
    pub fn parse(b: &[u8]) -> Result<Self> {
        check_len(b, EROFS_DIRENT_SIZE, "dirent")?;
        Ok(Dirent {
            nid: rd_u64(b, 0),
            nameoff: rd_u16(b, 8),
            file_type: b[10],
            reserved: b[11],
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = vec![0u8; EROFS_DIRENT_SIZE];
        wr_u64(&mut b, 0, self.nid);
        wr_u16(&mut b, 8, self.nameoff);
        b[10] = self.file_type;
        b[11] = self.reserved;
        b
    }
}

/// Decoded directory entry returned by the reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub nid: u64,
    pub name: String,
    pub file_type: u8,
}

// ---------------------------------------------------------------------------
// Xattrs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct XattrIbodyHeader {
    pub name_filter: u32,
    pub shared_count: u8,
    pub reserved: [u8; 7],
}

impl XattrIbodyHeader {
    pub fn parse(b: &[u8]) -> Result<Self> {
        check_len(b, EROFS_XATTR_IBODY_HEADER_SIZE, "xattr ibody header")?;
        let mut reserved = [0u8; 7];
        reserved.copy_from_slice(&b[5..12]);
        Ok(XattrIbodyHeader {
            name_filter: rd_u32(b, 0),
            shared_count: b[4],
            reserved,
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = vec![0u8; EROFS_XATTR_IBODY_HEADER_SIZE];
        wr_u32(&mut b, 0, self.name_filter);
        b[4] = self.shared_count;
        b[5..12].copy_from_slice(&self.reserved);
        b
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XattrEntry {
    pub name_index: u8,
    pub name_len: u8,
    pub value_len: u16,
    pub name: Vec<u8>,
    pub value: Vec<u8>,
}

impl XattrEntry {
    pub fn parse(b: &[u8]) -> Result<Self> {
        check_len(b, EROFS_XATTR_ENTRY_HEADER_SIZE, "xattr entry")?;
        // erofs_xattr_entry: e_name_len u8 @0, e_name_index u8 @1, e_value_size le16 @2
        let name_len = b[0] as usize;
        let name_index = b[1];
        let value_len = rd_u16(b, 2) as usize;
        check_len(b, 4 + name_len + value_len, "xattr entry body")?;
        Ok(XattrEntry {
            name_index,
            name_len: name_len as u8,
            value_len: value_len as u16,
            name: b[4..4 + name_len].to_vec(),
            value: b[4 + name_len..4 + name_len + value_len].to_vec(),
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let total = 4 + self.name.len() + self.value.len();
        let mut b = vec![0u8; align4(total)];
        b[0] = self.name.len() as u8;
        b[1] = self.name_index;
        wr_u16(&mut b, 2, self.value.len() as u16);
        b[4..4 + self.name.len()].copy_from_slice(&self.name);
        b[4 + self.name.len()..total].copy_from_slice(&self.value);
        b
    }
    pub fn encoded_size(&self) -> usize {
        align4(4 + self.name.len() + self.value.len())
    }
}

/// Long xattr prefix table entry: {u16 size, u8 base_index, infix[]}.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XattrLongPrefix {
    pub size: u16,
    pub base_index: u8,
    pub infix: Vec<u8>,
}

impl XattrLongPrefix {
    pub fn parse(b: &[u8]) -> Result<Self> {
        check_len(b, 3, "xattr long prefix")?;
        let size = rd_u16(b, 0) as usize;
        // `size` is the total entry size including the 3-byte header in
        // images written by erofs-utils; tolerate infix-length form.
        let infix_len = if size >= 3 && 3 + (size - 3) <= b.len() {
            size - 3
        } else {
            size
        };
        check_len(b, 3 + infix_len, "xattr long prefix infix")?;
        Ok(XattrLongPrefix {
            size: size as u16,
            base_index: b[2],
            infix: b[3..3 + infix_len].to_vec(),
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(3 + self.infix.len());
        b.extend_from_slice(&((3 + self.infix.len()) as u16).to_le_bytes());
        b.push(self.base_index);
        b.extend_from_slice(&self.infix);
        b
    }
    /// Full resolved prefix string for this table entry.
    pub fn full_prefix(&self) -> String {
        let base = xattr_name_prefix(self.base_index).unwrap_or("");
        let mut s = String::from(base);
        s.push_str(&String::from_utf8_lossy(&self.infix));
        s
    }
    pub fn total_size(&self) -> usize {
        if (self.size as usize) >= 3 + self.infix.len() {
            self.size as usize
        } else {
            3 + self.infix.len()
        }
    }
}

// ---------------------------------------------------------------------------
// Compressed cluster structures
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MapHeader {
    pub fragmentoff: u16,
    pub reserved1: u16,
    pub advise: u16,
    pub algorithmtype: u8,
    pub clusterbits: u8,
}

impl MapHeader {
    pub fn parse(b: &[u8]) -> Result<Self> {
        check_len(b, Z_EROFS_MAP_HEADER_SIZE, "z_erofs map header")?;
        Ok(MapHeader {
            fragmentoff: rd_u16(b, 0),
            reserved1: rd_u16(b, 2),
            advise: rd_u16(b, 4),
            algorithmtype: b[6],
            clusterbits: b[7],
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = vec![0u8; Z_EROFS_MAP_HEADER_SIZE];
        wr_u16(&mut b, 0, self.fragmentoff);
        wr_u16(&mut b, 2, self.reserved1);
        wr_u16(&mut b, 4, self.advise);
        b[6] = self.algorithmtype;
        b[7] = self.clusterbits;
        b
    }
    pub fn compacted_2b(&self) -> bool {
        self.advise & Z_EROFS_ADVISE_COMPACTED_2B != 0
    }
    pub fn big_pcluster(&self) -> bool {
        self.advise & (Z_EROFS_ADVISE_BIG_PCLUSTER_1 | Z_EROFS_ADVISE_BIG_PCLUSTER_2) != 0
    }
    pub fn inline_pcluster(&self) -> bool {
        self.advise & Z_EROFS_ADVISE_INLINE_PCLUSTER != 0
    }
    pub fn fragment_pcluster(&self) -> bool {
        self.advise & Z_EROFS_ADVISE_FRAGMENT_PCLUSTER != 0
    }
    pub fn interlaced_pcluster(&self) -> bool {
        self.advise & Z_EROFS_ADVISE_INTERLACED_PCLUSTER != 0
    }
    pub fn cluster_size(&self, blkszbits: u32) -> u32 {
        if self.clusterbits == 0 {
            1u32 << blkszbits
        } else {
            1u32 << self.clusterbits
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LclusterIndex {
    pub advise: u16,
    pub clusterofs: u16,
    /// blkaddr for HEAD/PLAIN, delta[0..2] for NONHEAD (stored here as
    /// the raw u32; use `delta()`).
    pub u: u32,
}

impl LclusterIndex {
    pub fn parse(b: &[u8]) -> Result<Self> {
        check_len(b, Z_EROFS_LCLUSTER_INDEX_SIZE, "lcluster index")?;
        Ok(LclusterIndex {
            advise: rd_u16(b, 0),
            clusterofs: rd_u16(b, 2),
            u: rd_u32(b, 4),
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = vec![0u8; Z_EROFS_LCLUSTER_INDEX_SIZE];
        wr_u16(&mut b, 0, self.advise);
        wr_u16(&mut b, 2, self.clusterofs);
        wr_u32(&mut b, 4, self.u);
        b
    }
    pub fn lcluster_type(&self) -> u16 {
        // Type lives in the low two bits of di_advise. Tolerate images
        // that place it in the top two bits.
        let low = self.advise & Z_EROFS_LCLUSTER_TYPE_MASK;
        if low == 0 && self.advise & 0x3FFF == 0 && (self.advise >> 14) != 0 {
            (self.advise >> 14) & 0x3
        } else {
            low
        }
    }
    pub fn blkaddr(&self) -> u32 {
        self.u
    }
    pub fn delta(&self) -> [u16; 2] {
        [(self.u & 0xFFFF) as u16, (self.u >> 16) as u16]
    }
    pub fn set_blkaddr(&mut self, blkaddr: u32) {
        self.u = blkaddr;
    }
    pub fn set_delta(&mut self, d0: u16, d1: u16) {
        self.u = (d0 as u32) | ((d1 as u32) << 16);
    }
}

// ---------------------------------------------------------------------------
// Tests for the shared structures / crc32c
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32c_check_value() {
        // Standard CRC-32C check value 0xE3069283 is with final xor;
        // crc32c() here is the raw erofs_crc32c (no final xor), which
        // is what the superblock checksum compares against.
        assert_eq!(crc32c(!0, b"123456789") ^ !0, 0xE306_9283);
        assert_eq!(crc32c(!0, b"123456789"), !0xE306_9283u32);
        assert_eq!(crc32c(!0, b""), !0);
    }

    #[test]
    fn superblock_roundtrip() {
        let mut sb = SuperBlock::default();
        sb.meta_blkaddr = 7;
        sb.xattr_blkaddr = 9;
        sb.blocks = 1234;
        sb.root_nid = 36;
        sb.feature_compat = SB_CHKSUM;
        sb.packed_nid = 55;
        sb.volume_name[..5].copy_from_slice(b"test\0");
        let bytes = sb.to_bytes();
        assert_eq!(bytes.len(), EROFS_SUPER_BLOCK_SIZE);
        let back = SuperBlock::parse(&bytes).unwrap();
        assert_eq!(back, sb);
    }

    #[test]
    fn inode_roundtrip() {
        let mut c = InodeCompact::default();
        c.mode = 0o100644;
        c.set_size(0x1_2345);
        c.format = make_inode_format(false, FLAT_INLINE);
        let back = InodeCompact::parse(&c.to_bytes()).unwrap();
        assert_eq!(back, c);
        assert_eq!(back.size(), 0x1_2345);
        assert_eq!(inode_datalayout(back.format), FLAT_INLINE);
        assert!(!inode_is_extended(back.format));

        let mut e = InodeExtended::default();
        e.mode = 0o40755;
        e.set_size(0x1_0000_0005);
        e.format = make_inode_format(true, COMPRESSED_COMPACT);
        let back = InodeExtended::parse(&e.to_bytes()).unwrap();
        assert_eq!(back, e);
        assert_eq!(back.size(), 0x1_0000_0005);
        assert!(inode_is_extended(back.format));
    }

    #[test]
    fn misc_structs_roundtrip() {
        let d = Dirent { nid: 42, nameoff: 24, file_type: 1, reserved: 0 };
        assert_eq!(Dirent::parse(&d.to_bytes()).unwrap(), d);

        let h = MapHeader { fragmentoff: 3, reserved1: 0, advise: 0x10, algorithmtype: COMPR_ALG_LZ4, clusterbits: 12 };
        assert_eq!(MapHeader::parse(&h.to_bytes()).unwrap(), h);

        let mut li = LclusterIndex { advise: Z_EROFS_LCLUSTER_TYPE_NONHEAD, clusterofs: 2, u: 0 };
        li.set_delta(2, 3);
        let back = LclusterIndex::parse(&li.to_bytes()).unwrap();
        assert_eq!(back.lcluster_type(), Z_EROFS_LCLUSTER_TYPE_NONHEAD);
        assert_eq!(back.delta(), [2, 3]);

        let x = XattrEntry {
            name_index: XATTR_NAME_INDEX_SECURITY,
            name_len: 7,
            value_len: 3,
            name: b"selinux".to_vec(),
            value: b"abc".to_vec(),
        };
        let back = XattrEntry::parse(&x.to_bytes()).unwrap();
        assert_eq!(back.name, x.name);
        assert_eq!(back.value, x.value);

        let hdr = XattrIbodyHeader { name_filter: 0, shared_count: 2, reserved: [0; 7] };
        assert_eq!(XattrIbodyHeader::parse(&hdr.to_bytes()).unwrap(), hdr);
    }
}

/// Build a minimal hand-made EROFS image used by reader/extract tests.
///
/// Layout (block size 4096):
///   block 0: superblock at offset 1024 (with SB_CHKSUM)
///   block 1: meta block (inodes)
///   block 2..3: plain file data (5000 bytes)
///   block 4: chunk file chunk0, block 5: chunk file chunk2 (chunk1 = hole)
///   block 6: inner file data for subdir child (plain, 1 block, size 5+pad)
///
/// Inode nids are spaced 16 slots (512 bytes) apart so inline tails and
/// chunk indexes never collide with the next inode.
#[cfg(test)]
pub(crate) mod test_image {
    use super::*;

    pub const ROOT_NID: u64 = 36;
    pub const PLAIN_NID: u64 = 52;
    pub const INLINE_NID: u64 = 68;
    pub const SYMLINK_NID: u64 = 84;
    pub const SUBDIR_NID: u64 = 100;
    pub const CHUNK_NID: u64 = 116;
    pub const INNER_NID: u64 = 132;

    pub const PLAIN_CONTENT_LEN: usize = 5000;
    pub const INLINE_CONTENT: &[u8] = b"hello inline\n";
    pub const SYMLINK_TARGET: &str = "/system/bin/sh";
    pub const SELINUX_LABEL: &str = "u:object_r:system_file:s0";

    pub fn plain_content() -> Vec<u8> {
        (0..PLAIN_CONTENT_LEN).map(|i| (i % 251) as u8).collect()
    }
    pub fn chunk_content() -> Vec<u8> {
        let mut v = vec![b'A'; 4096];
        v.extend(vec![0u8; 4096]); // hole
        let mut tail = vec![b'C'; 4096];
        tail.truncate(4086);
        v.extend(tail);
        v
    }
    pub const INNER_CONTENT: &[u8] = b"inner";

    fn dir_data(entries: &[(u64, &str, u8)]) -> Vec<u8> {
        let count = entries.len();
        let mut names_off = (count * EROFS_DIRENT_SIZE) as u16;
        let mut out = Vec::new();
        let mut name_area = Vec::new();
        for (nid, name, ft) in entries {
            let d = Dirent { nid: *nid, nameoff: names_off, file_type: *ft, reserved: 0 };
            out.extend_from_slice(&d.to_bytes());
            names_off += name.len() as u16;
            name_area.extend_from_slice(name.as_bytes());
        }
        out.extend_from_slice(&name_area);
        out
    }

    fn selinux_ibody() -> Vec<u8> {
        let hdr = XattrIbodyHeader { name_filter: 0, shared_count: 0, reserved: [0; 7] };
        let mut v = hdr.to_bytes();
        let entry = XattrEntry {
            name_index: XATTR_NAME_INDEX_SECURITY,
            name_len: 7,
            value_len: SELINUX_LABEL.len() as u16,
            name: b"selinux".to_vec(),
            value: SELINUX_LABEL.as_bytes().to_vec(),
        };
        v.extend_from_slice(&entry.to_bytes());
        v
    }

    fn compact(mode: u16, nlink: u16, size: u64, layout: u8, extra: u32, xattr_icount: u16) -> InodeCompact {
        let mut ino = InodeCompact::default();
        ino.mode = mode;
        ino.nlink = nlink;
        ino.uid = 1000;
        ino.gid = 1000;
        ino.mtime = 1_700_000_000;
        ino.mtime_nsec = 0;
        ino.xattr_icount = xattr_icount;
        ino.format = make_inode_format(false, layout);
        ino.set_size(size);
        ino.compressed_blocks = extra;
        ino
    }

    pub fn build() -> Vec<u8> {
        const BLKSZ: usize = 4096;
        let mut img = vec![0u8; BLKSZ * 8];
        let meta_off = BLKSZ; // block 1

        // --- root directory (FLAT_INLINE) ---
        let root_entries: [(u64, &str, u8); 5] = [
            (CHUNK_NID, "chunk_file", EROFS_FT_REG_FILE),
            (INLINE_NID, "inline_file", EROFS_FT_REG_FILE),
            (PLAIN_NID, "plain_file", EROFS_FT_REG_FILE),
            (SUBDIR_NID, "subdir", EROFS_FT_DIR),
            (SYMLINK_NID, "symlink", EROFS_FT_SYMLINK),
        ];
        let root_data = dir_data(&root_entries);
        let root_ino = compact(0o40755, 2, root_data.len() as u64, FLAT_INLINE, 0, 0);
        let off = meta_off + (ROOT_NID as usize) * 32;
        img[off..off + 32].copy_from_slice(&root_ino.to_bytes());
        img[off + 32..off + 32 + root_data.len()].copy_from_slice(&root_data);

        // --- plain file (2 blocks at block 2) ---
        let plain = plain_content();
        // raw_blkaddr must be 3: data is written at block 3 below
        // (block 2 holds meta slots, e.g. INNER_NID at meta+4224).
        // The previous value 2 made the reader read block 2 (zeros).
        let ino = compact(0o100644, 1, plain.len() as u64, FLAT_PLAIN, 3, 0);
        let off = meta_off + (PLAIN_NID as usize) * 32;
        img[off..off + 32].copy_from_slice(&ino.to_bytes());
        // Data blocks start at block 3: meta inode slots (nid*32 from
        // block 1) reach past block 1 into block 2 (INNER_NID at
        // meta+4224), so block 2 must not hold file data.
        img[3 * BLKSZ..3 * BLKSZ + plain.len()].copy_from_slice(&plain);

        // --- inline file with selinux xattr ---
        let ibody = selinux_ibody();
        let ino = compact(
            0o100600,
            1,
            INLINE_CONTENT.len() as u64,
            FLAT_INLINE,
            0,
            ((ibody.len() - 12) / 4 + 1) as u16,
        );
        let off = meta_off + (INLINE_NID as usize) * 32;
        img[off..off + 32].copy_from_slice(&ino.to_bytes());
        img[off + 32..off + 32 + ibody.len()].copy_from_slice(&ibody);
        let tail = off + 32 + ibody.len();
        img[tail..tail + INLINE_CONTENT.len()].copy_from_slice(INLINE_CONTENT);

        // --- symlink (FLAT_INLINE) ---
        let ino = compact(0o120777, 1, SYMLINK_TARGET.len() as u64, FLAT_INLINE, 0, 0);
        let off = meta_off + (SYMLINK_NID as usize) * 32;
        img[off..off + 32].copy_from_slice(&ino.to_bytes());
        img[off + 32..off + 32 + SYMLINK_TARGET.len()].copy_from_slice(SYMLINK_TARGET.as_bytes());

        // --- subdir (FLAT_INLINE) with one entry ---
        let sub_data = dir_data(&[(INNER_NID, "inner.txt", EROFS_FT_REG_FILE)]);
        let ino = compact(0o40750, 2, sub_data.len() as u64, FLAT_INLINE, 0, 0);
        let off = meta_off + (SUBDIR_NID as usize) * 32;
        img[off..off + 32].copy_from_slice(&ino.to_bytes());
        img[off + 32..off + 32 + sub_data.len()].copy_from_slice(&sub_data);

        // --- inner file (FLAT_INLINE) ---
        let ino = compact(0o100644, 1, INNER_CONTENT.len() as u64, FLAT_INLINE, 0, 0);
        let off = meta_off + (INNER_NID as usize) * 32;
        img[off..off + 32].copy_from_slice(&ino.to_bytes());
        img[off + 32..off + 32 + INNER_CONTENT.len()].copy_from_slice(INNER_CONTENT);

        // --- chunk-based file: 3 chunks, middle is a hole ---
        let chunk = chunk_content();
        let ino = compact(0o100644, 1, chunk.len() as u64, CHUNK_BASED, 0, 0);
        // chunk-format field: chunkbits delta 0 (=> block size), plain format
        let off = meta_off + (CHUNK_NID as usize) * 32;
        img[off..off + 32].copy_from_slice(&ino.to_bytes());
        // chunk index entries right after the inode (no xattrs)
        let idx_off = off + 32;
        for (i, blk) in [5u32, EROFS_NULL_ADDR, 6u32].iter().enumerate() {
            img[idx_off + i * 4..idx_off + i * 4 + 4].copy_from_slice(&blk.to_le_bytes());
        }
        img[5 * BLKSZ..5 * BLKSZ + 4096].copy_from_slice(&chunk[..4096]);
        img[6 * BLKSZ..6 * BLKSZ + 4086].copy_from_slice(&chunk[8192..]);

        // --- superblock (checksum over the block with field zeroed) ---
        let mut sb = SuperBlock::default();
        sb.feature_compat = SB_CHKSUM;
        sb.blkszbits = 12;
        sb.root_nid = ROOT_NID as u16;
        sb.blocks = 8;
        sb.meta_blkaddr = 1;
        sb.xattr_blkaddr = 0;
        sb.build_time = 1_700_000_000;
        let sb_bytes = sb.to_bytes();
        img[EROFS_SUPER_OFFSET..EROFS_SUPER_OFFSET + sb_bytes.len()].copy_from_slice(&sb_bytes);
        // checksum: crc32c(seed !0) over block[1024..4096] with field zeroed
        let mut block = img[EROFS_SUPER_OFFSET..BLKSZ].to_vec();
        block[4..8].copy_from_slice(&0u32.to_le_bytes());
        let crc = crc32c(!0, &block);
        img[EROFS_SUPER_OFFSET + 4..EROFS_SUPER_OFFSET + 8].copy_from_slice(&crc.to_le_bytes());
        img
    }
}

pub fn rd_u16_pub(b: &[u8], off: usize) -> u16 { rd_u16(b, off) }
pub fn rd_u32_pub(b: &[u8], off: usize) -> u32 { rd_u32(b, off) }
pub fn rd_u64_pub(b: &[u8], off: usize) -> u64 { rd_u64(b, off) }
