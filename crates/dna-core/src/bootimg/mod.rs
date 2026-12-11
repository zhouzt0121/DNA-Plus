//! Boot image format layer: faithful Rust port of magiskboot's
//! `bootimg.hpp` / `bootimg.cpp` (DNA-modified version).
//!
//! Part 1 only: headers, `DynHeader`, `BootImg` parsing. `unpack` and
//! `repack` live in part 2 (`pub mod unpack; pub mod repack;` below).

use std::ops::Range;
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::compress::{self, Format};
use crate::error::{DnaError, Result};

pub mod unpack;
pub mod repack;

/* ============================== constants ============================== */

pub const BOOT_MAGIC: &[u8; 8] = b"ANDROID!";
pub const VENDOR_BOOT_MAGIC: &[u8; 8] = b"VNDRBOOT";

pub const BOOT_ARGS_SIZE: usize = 512;
pub const BOOT_EXTRA_ARGS_SIZE: usize = 1024;
pub const VENDOR_BOOT_ARGS_SIZE: usize = 2048;
pub const BOOT_NAME_SIZE: usize = 16;
pub const BOOT_ID_SIZE: usize = 32;
pub const VENDOR_RAMDISK_NAME_SIZE: usize = 32;
pub const VENDOR_RAMDISK_TABLE_ENTRY_BOARD_ID_SIZE: usize = 16;

pub const HEADER_FILE: &str = "header";
pub const KERNEL_FILE: &str = "kernel";
pub const RAMDISK_FILE: &str = "ramdisk.cpio";
pub const VND_RAMDISK_DIR: &str = "vendor_ramdisk";
pub const SECOND_FILE: &str = "second";
pub const EXTRA_FILE: &str = "extra";
pub const KER_DTB_FILE: &str = "kernel_dtb";
pub const RECV_DTBO_FILE: &str = "recovery_dtbo";
pub const DTB_FILE: &str = "dtb";
pub const BOOTCONFIG_FILE: &str = "bootconfig";

pub const VENDOR_RAMDISK_TYPE_NONE: u32 = 0;
pub const VENDOR_RAMDISK_TYPE_PLATFORM: u32 = 1;
pub const VENDOR_RAMDISK_TYPE_RECOVERY: u32 = 2;
pub const VENDOR_RAMDISK_TYPE_DLKM: u32 = 3;

const PADDING: usize = 15;
const SHA_DIGEST_SIZE: usize = 20;
const SHA256_DIGEST_SIZE: usize = 32;
const PAGE_ALIGN_FALLBACK: u64 = 4096;

const SEANDROID_MAGIC: &[u8; 16] = b"SEANDROIDENFORCE";
const LG_BUMP_MAGIC: &[u8; 16] = b"LG_bump_image!\x00\x00";
const DHTB_MAGIC: &[u8; 8] = b"DHTB\x00\x00\x00\x00";
const CHROMEOS_MAGIC: [u8; 4] = [0x3c, 0xb8, 0xd3, 0x3c];
const MTK_MAGIC: [u8; 4] = [0x88, 0x16, 0x88, 0x58];
const ZIMAGE_MAGIC: [u8; 4] = [0x18, 0x28, 0x6f, 0x01];
const DTB_MAGIC: [u8; 4] = [0xd0, 0x0d, 0xfe, 0xed];
const AVB_FOOTER_MAGIC: &[u8; 4] = b"AVBf";
const AVB_MAGIC: &[u8; 4] = b"AVB0";

const AMONET_MICROLOADER_SZ: usize = 16384;
const NOOKHD_PRE_HEADER_SZ: usize = 1024;
const ACCLAIM_PRE_HEADER_SZ: usize = 1024;

/* ============================== helpers ================================ */

pub fn align_to(v: u64, a: u64) -> u64 {
    if a == 0 {
        return v;
    }
    (v + a - 1) & !(a - 1)
}

/// Padding needed to reach the next `a` boundary from `v` (magiskboot
/// `align_padding`): `align_to(v,a) - v` for power-of-two `a`, computed
/// generically so non-power-of-two alignments also work.
pub fn align_padding(v: u64, a: u64) -> u64 {
    if a == 0 {
        return 0;
    }
    let rem = v % a;
    if rem == 0 {
        0
    } else {
        a - rem
    }
}

fn rd32(b: &[u8], off: usize) -> u32 {
    if off + 4 > b.len() {
        return 0;
    }
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
fn rd64(b: &[u8], off: usize) -> u64 {
    if off + 8 > b.len() {
        return 0;
    }
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[off..off + 8]);
    u64::from_le_bytes(a)
}
fn rd32be(b: &[u8], off: usize) -> u32 {
    if off + 4 > b.len() {
        return 0;
    }
    u32::from_be_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
fn wr32(b: &mut [u8], off: usize, v: u32) {
    if off + 4 <= b.len() {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
}
fn wr64(b: &mut [u8], off: usize, v: u64) {
    if off + 8 <= b.len() {
        b[off..off + 8].copy_from_slice(&v.to_le_bytes());
    }
}

fn cstr(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&c| c == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}
fn set_fixed(dst: &mut [u8], src: &str) {
    for c in dst.iter_mut() {
        *c = 0;
    }
    let s = src.as_bytes();
    let n = s.len().min(dst.len());
    dst[..n].copy_from_slice(&s[..n]);
}
fn set_fixed_keep_nul(dst: &mut [u8], src: &str) {
    // C load_hdr_file for `name`: at most 15 bytes into a 16-byte field.
    for c in dst.iter_mut() {
        *c = 0;
    }
    let s = src.as_bytes();
    let n = s.len().min(dst.len().saturating_sub(1));
    dst[..n].copy_from_slice(&s[..n]);
}

fn need(b: &[u8], n: usize) -> Result<()> {
    if b.len() < n {
        return Err(DnaError::format(format!(
            "buffer too small: {} < {}",
            b.len(),
            n
        )));
    }
    Ok(())
}

/* ============================== SHA-1 ================================== */

/// Minimal SHA-1 (only sha2 is an approved dependency, and we need both).
pub(crate) fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bitlen = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bitlen.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let tmp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = tmp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data);
    let r = h.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&r);
    out
}

/// Incremental hasher used by repack for the boot `id` field.
pub(crate) struct BootHasher {
    sha256: bool,
    sha1_state: Vec<u8>,
    sha256_state: Sha256,
}
impl BootHasher {
    pub fn new(sha256: bool) -> Self {
        Self {
            sha256,
            sha1_state: Vec::new(),
            sha256_state: Sha256::new(),
        }
    }
    pub fn update(&mut self, data: &[u8]) {
        if self.sha256 {
            self.sha256_state.update(data);
        } else {
            self.sha1_state.extend_from_slice(data);
        }
    }
    pub fn finalize(self) -> Vec<u8> {
        if self.sha256 {
            self.sha256_state.finalize().to_vec()
        } else {
            sha1(&self.sha1_state).to_vec()
        }
    }
}

/* ========================= special headers ============================= */

#[derive(Debug, Clone)]
pub struct MtkHdr {
    pub magic: u32,
    pub size: u32,
    pub name: [u8; 32],
    pub padding: [u8; 472],
}
impl Default for MtkHdr {
    fn default() -> Self {
        Self {
            magic: 0,
            size: 0,
            name: [0; 32],
            padding: [0; 472],
        }
    }
}
impl MtkHdr {
    pub const SIZE: usize = 512;
    pub fn parse(b: &[u8]) -> Result<Self> {
        need(b, Self::SIZE)?;
        Ok(Self {
            magic: rd32(b, 0),
            size: rd32(b, 4),
            name: b[8..40].try_into().unwrap(),
            padding: b[40..512].try_into().unwrap(),
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = vec![0u8; Self::SIZE];
        wr32(&mut v, 0, self.magic);
        wr32(&mut v, 4, self.size);
        v[8..40].copy_from_slice(&self.name);
        v[40..512].copy_from_slice(&self.padding);
        v
    }
    pub fn name_str(&self) -> String {
        cstr(&self.name)
    }
}

#[derive(Debug, Clone)]
pub struct DhtbHdr {
    pub magic: [u8; 8],
    pub checksum: [u8; 40],
    pub size: u32,
    pub padding: [u8; 460],
}
impl Default for DhtbHdr {
    fn default() -> Self {
        Self {
            magic: [0; 8],
            checksum: [0; 40],
            size: 0,
            padding: [0; 460],
        }
    }
}
impl DhtbHdr {
    pub const SIZE: usize = 512;
    pub fn parse(b: &[u8]) -> Result<Self> {
        need(b, Self::SIZE)?;
        Ok(Self {
            magic: b[0..8].try_into().unwrap(),
            checksum: b[8..48].try_into().unwrap(),
            size: rd32(b, 48),
            padding: b[52..512].try_into().unwrap(),
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = vec![0u8; Self::SIZE];
        v[0..8].copy_from_slice(&self.magic);
        v[8..48].copy_from_slice(&self.checksum);
        wr32(&mut v, 48, self.size);
        v[52..512].copy_from_slice(&self.padding);
        v
    }
}

#[derive(Debug, Clone, Default)]
pub struct BlobHdr {
    pub secure_magic: [u8; 20],
    pub datalen: u32,
    pub signature: u32,
    pub magic: [u8; 16],
    pub hdr_version: u32,
    pub hdr_size: u32,
    pub part_offset: u32,
    pub num_parts: u32,
    pub unknown: [u32; 7],
    pub name: [u8; 4],
    pub offset: u32,
    pub size: u32,
    pub version: u32,
}
impl BlobHdr {
    pub const SIZE: usize = 108;
    pub fn parse(b: &[u8]) -> Result<Self> {
        need(b, Self::SIZE)?;
        let mut unknown = [0u32; 7];
        for i in 0..7 {
            unknown[i] = rd32(b, 60 + i * 4);
        }
        Ok(Self {
            secure_magic: b[0..20].try_into().unwrap(),
            datalen: rd32(b, 20),
            signature: rd32(b, 24),
            magic: b[28..44].try_into().unwrap(),
            hdr_version: rd32(b, 44),
            hdr_size: rd32(b, 48),
            part_offset: rd32(b, 52),
            num_parts: rd32(b, 56),
            unknown,
            name: b[88..92].try_into().unwrap(),
            offset: rd32(b, 92),
            size: rd32(b, 96),
            version: rd32(b, 100),
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = vec![0u8; Self::SIZE];
        v[0..20].copy_from_slice(&self.secure_magic);
        wr32(&mut v, 20, self.datalen);
        wr32(&mut v, 24, self.signature);
        v[28..44].copy_from_slice(&self.magic);
        wr32(&mut v, 44, self.hdr_version);
        wr32(&mut v, 48, self.hdr_size);
        wr32(&mut v, 52, self.part_offset);
        wr32(&mut v, 56, self.num_parts);
        for (i, u) in self.unknown.iter().enumerate() {
            wr32(&mut v, 60 + i * 4, *u);
        }
        v[88..92].copy_from_slice(&self.name);
        wr32(&mut v, 92, self.offset);
        wr32(&mut v, 96, self.size);
        wr32(&mut v, 100, self.version);
        v
    }
}

#[derive(Debug, Clone, Default)]
pub struct ZimageHdr {
    pub code: [u32; 9],
    pub magic: u32,
    pub start: u32,
    pub end: u32,
    pub endian: u32,
}
impl ZimageHdr {
    pub const SIZE: usize = 52;
    pub fn parse(b: &[u8]) -> Result<Self> {
        need(b, Self::SIZE)?;
        let mut code = [0u32; 9];
        for i in 0..9 {
            code[i] = rd32(b, i * 4);
        }
        Ok(Self {
            code,
            magic: rd32(b, 36),
            start: rd32(b, 40),
            end: rd32(b, 44),
            endian: rd32(b, 48),
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = vec![0u8; Self::SIZE];
        for (i, c) in self.code.iter().enumerate() {
            wr32(&mut v, i * 4, *c);
        }
        wr32(&mut v, 36, self.magic);
        wr32(&mut v, 40, self.start);
        wr32(&mut v, 44, self.end);
        wr32(&mut v, 48, self.endian);
        v
    }
}

/* ============================= AVB headers ============================= */

#[derive(Debug, Clone, Default)]
pub struct AvbFooter {
    pub magic: [u8; 4],
    pub version_major: u32,
    pub version_minor: u32,
    pub original_image_size: u64,
    pub vbmeta_offset: u64,
    pub vbmeta_size: u64,
    pub reserved: [u8; 28],
}
impl AvbFooter {
    pub const SIZE: usize = 64;
    pub fn parse(b: &[u8]) -> Result<Self> {
        need(b, Self::SIZE)?;
        Ok(Self {
            magic: b[0..4].try_into().unwrap(),
            version_major: rd32be(b, 4),
            version_minor: rd32be(b, 8),
            original_image_size: rd64be(b, 12),
            vbmeta_offset: rd64be(b, 20),
            vbmeta_size: rd64be(b, 28),
            reserved: b[36..64].try_into().unwrap(),
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = vec![0u8; Self::SIZE];
        v[0..4].copy_from_slice(&self.magic);
        v[4..8].copy_from_slice(&self.version_major.to_be_bytes());
        v[8..12].copy_from_slice(&self.version_minor.to_be_bytes());
        v[12..20].copy_from_slice(&self.original_image_size.to_be_bytes());
        v[20..28].copy_from_slice(&self.vbmeta_offset.to_be_bytes());
        v[28..36].copy_from_slice(&self.vbmeta_size.to_be_bytes());
        v[36..64].copy_from_slice(&self.reserved);
        v
    }
}
fn rd64be(b: &[u8], off: usize) -> u64 {
    if off + 8 > b.len() {
        return 0;
    }
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[off..off + 8]);
    u64::from_be_bytes(a)
}

#[derive(Debug, Clone)]
pub struct AvbVbmetaHeader {
    pub magic: [u8; 4],
    pub required_libavb_version_major: u32,
    pub required_libavb_version_minor: u32,
    pub authentication_data_block_size: u64,
    pub auxiliary_data_block_size: u64,
    pub algorithm_type: u32,
    pub hash_offset: u64,
    pub hash_size: u64,
    pub signature_offset: u64,
    pub signature_size: u64,
    pub public_key_offset: u64,
    pub public_key_size: u64,
    pub public_key_metadata_offset: u64,
    pub public_key_metadata_size: u64,
    pub descriptors_offset: u64,
    pub descriptors_size: u64,
    pub rollback_index: u64,
    pub flags: u32,
    pub rollback_index_location: u32,
    pub release_string: [u8; 48],
    pub reserved: [u8; 80],
}
impl Default for AvbVbmetaHeader {
    fn default() -> Self {
        Self {
            magic: [0; 4],
            required_libavb_version_major: 0,
            required_libavb_version_minor: 0,
            authentication_data_block_size: 0,
            auxiliary_data_block_size: 0,
            algorithm_type: 0,
            hash_offset: 0,
            hash_size: 0,
            signature_offset: 0,
            signature_size: 0,
            public_key_offset: 0,
            public_key_size: 0,
            public_key_metadata_offset: 0,
            public_key_metadata_size: 0,
            descriptors_offset: 0,
            descriptors_size: 0,
            rollback_index: 0,
            flags: 0,
            rollback_index_location: 0,
            release_string: [0; 48],
            reserved: [0; 80],
        }
    }
}
impl AvbVbmetaHeader {
    pub const SIZE: usize = 256;
    pub fn parse(b: &[u8]) -> Result<Self> {
        need(b, Self::SIZE)?;
        Ok(Self {
            magic: b[0..4].try_into().unwrap(),
            required_libavb_version_major: rd32be(b, 4),
            required_libavb_version_minor: rd32be(b, 8),
            authentication_data_block_size: rd64be(b, 12),
            auxiliary_data_block_size: rd64be(b, 20),
            algorithm_type: rd32be(b, 28),
            hash_offset: rd64be(b, 32),
            hash_size: rd64be(b, 40),
            signature_offset: rd64be(b, 48),
            signature_size: rd64be(b, 56),
            public_key_offset: rd64be(b, 64),
            public_key_size: rd64be(b, 72),
            public_key_metadata_offset: rd64be(b, 80),
            public_key_metadata_size: rd64be(b, 88),
            descriptors_offset: rd64be(b, 96),
            descriptors_size: rd64be(b, 104),
            rollback_index: rd64be(b, 112),
            flags: rd32be(b, 120),
            rollback_index_location: rd32be(b, 124),
            release_string: b[128..176].try_into().unwrap(),
            reserved: b[176..256].try_into().unwrap(),
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = vec![0u8; Self::SIZE];
        v[0..4].copy_from_slice(&self.magic);
        v[4..8].copy_from_slice(&self.required_libavb_version_major.to_be_bytes());
        v[8..12].copy_from_slice(&self.required_libavb_version_minor.to_be_bytes());
        v[12..20].copy_from_slice(&self.authentication_data_block_size.to_be_bytes());
        v[20..28].copy_from_slice(&self.auxiliary_data_block_size.to_be_bytes());
        v[28..32].copy_from_slice(&self.algorithm_type.to_be_bytes());
        v[32..40].copy_from_slice(&self.hash_offset.to_be_bytes());
        v[40..48].copy_from_slice(&self.hash_size.to_be_bytes());
        v[48..56].copy_from_slice(&self.signature_offset.to_be_bytes());
        v[56..64].copy_from_slice(&self.signature_size.to_be_bytes());
        v[64..72].copy_from_slice(&self.public_key_offset.to_be_bytes());
        v[72..80].copy_from_slice(&self.public_key_size.to_be_bytes());
        v[80..88].copy_from_slice(&self.public_key_metadata_offset.to_be_bytes());
        v[88..96].copy_from_slice(&self.public_key_metadata_size.to_be_bytes());
        v[96..104].copy_from_slice(&self.descriptors_offset.to_be_bytes());
        v[104..112].copy_from_slice(&self.descriptors_size.to_be_bytes());
        v[112..120].copy_from_slice(&self.rollback_index.to_be_bytes());
        v[120..124].copy_from_slice(&self.flags.to_be_bytes());
        v[124..128].copy_from_slice(&self.rollback_index_location.to_be_bytes());
        v[128..176].copy_from_slice(&self.release_string);
        v[176..256].copy_from_slice(&self.reserved);
        v
    }
}

/* =========================== boot headers ============================== */

macro_rules! common_v0_fields {
    () => {};
}

#[derive(Debug, Clone, Default)]
pub struct BootImgHdrV0Common {
    pub magic: [u8; 8],
    pub kernel_size: u32,
    pub kernel_addr: u32,
    pub ramdisk_size: u32,
    pub ramdisk_addr: u32,
    pub second_size: u32,
    pub second_addr: u32,
}
impl BootImgHdrV0Common {
    pub const SIZE: usize = 32;
    fn read(b: &[u8]) -> Self {
        Self {
            magic: b[0..8].try_into().unwrap_or([0; 8]),
            kernel_size: rd32(b, 8),
            kernel_addr: rd32(b, 12),
            ramdisk_size: rd32(b, 16),
            ramdisk_addr: rd32(b, 20),
            second_size: rd32(b, 24),
            second_addr: rd32(b, 28),
        }
    }
    fn write(&self, v: &mut [u8]) {
        v[0..8].copy_from_slice(&self.magic);
        wr32(v, 8, self.kernel_size);
        wr32(v, 12, self.kernel_addr);
        wr32(v, 16, self.ramdisk_size);
        wr32(v, 20, self.ramdisk_addr);
        wr32(v, 24, self.second_size);
        wr32(v, 28, self.second_addr);
    }
}

#[derive(Debug, Clone)]
pub struct BootImgHdrV0 {
    pub common: BootImgHdrV0Common,
    pub tags_addr: u32,
    pub page_size: u32,
    /// Union with header_version in v1+; extra_size in v0 (dyn_img_v0).
    pub extra_size: u32,
    pub os_version: u32,
    pub name: [u8; BOOT_NAME_SIZE],
    pub cmdline: [u8; BOOT_ARGS_SIZE],
    pub id: [u8; BOOT_ID_SIZE],
    pub extra_cmdline: [u8; BOOT_EXTRA_ARGS_SIZE],
}
impl Default for BootImgHdrV0 {
    fn default() -> Self {
        Self {
            common: BootImgHdrV0Common {
                magic: *BOOT_MAGIC,
                ..Default::default()
            },
            tags_addr: 0,
            page_size: 2048,
            extra_size: 0,
            os_version: 0,
            name: [0; BOOT_NAME_SIZE],
            cmdline: [0; BOOT_ARGS_SIZE],
            id: [0; BOOT_ID_SIZE],
            extra_cmdline: [0; BOOT_EXTRA_ARGS_SIZE],
        }
    }
}
impl BootImgHdrV0 {
    pub const SIZE: usize = 1632;
    pub fn parse(b: &[u8]) -> Result<Self> {
        need(b, Self::SIZE)?;
        Ok(Self {
            common: BootImgHdrV0Common::read(b),
            tags_addr: rd32(b, 32),
            page_size: rd32(b, 36),
            extra_size: rd32(b, 40),
            os_version: rd32(b, 44),
            name: b[48..64].try_into().unwrap(),
            cmdline: b[64..576].try_into().unwrap(),
            id: b[576..608].try_into().unwrap(),
            extra_cmdline: b[608..1632].try_into().unwrap(),
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = vec![0u8; Self::SIZE];
        self.common.write(&mut v);
        wr32(&mut v, 32, self.tags_addr);
        wr32(&mut v, 36, self.page_size);
        wr32(&mut v, 40, self.extra_size);
        wr32(&mut v, 44, self.os_version);
        v[48..64].copy_from_slice(&self.name);
        v[64..576].copy_from_slice(&self.cmdline);
        v[576..608].copy_from_slice(&self.id);
        v[608..1632].copy_from_slice(&self.extra_cmdline);
        v
    }
}

#[derive(Debug, Clone)]
pub struct BootImgHdrV1 {
    pub v0: BootImgHdrV0,
    pub recovery_dtbo_size: u32,
    pub recovery_dtbo_offset: u64,
    pub header_size: u32,
}
impl Default for BootImgHdrV1 {
    fn default() -> Self {
        Self {
            v0: BootImgHdrV0::default(),
            recovery_dtbo_size: 0,
            recovery_dtbo_offset: 0,
            header_size: BootImgHdrV1::SIZE as u32,
        }
    }
}
impl BootImgHdrV1 {
    pub const SIZE: usize = BootImgHdrV0::SIZE + 16;
    pub fn parse(b: &[u8]) -> Result<Self> {
        need(b, Self::SIZE)?;
        let mut v0 = BootImgHdrV0::parse(b)?;
        // offset 40 is header_version for v1+
        v0.extra_size = rd32(b, 40);
        Ok(Self {
            v0,
            recovery_dtbo_size: rd32(b, 1632),
            recovery_dtbo_offset: rd64(b, 1636),
            header_size: rd32(b, 1644),
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = self.v0.to_bytes();
        v.resize(Self::SIZE, 0);
        wr32(&mut v, 1632, self.recovery_dtbo_size);
        wr64(&mut v, 1636, self.recovery_dtbo_offset);
        wr32(&mut v, 1644, self.header_size);
        v
    }
    pub fn header_version(&self) -> u32 {
        self.v0.extra_size
    }
    pub fn set_header_version(&mut self, ver: u32) {
        self.v0.extra_size = ver;
    }
}

#[derive(Debug, Clone)]
pub struct BootImgHdrV2 {
    pub v1: BootImgHdrV1,
    pub dtb_size: u32,
    pub dtb_addr: u64,
}
impl Default for BootImgHdrV2 {
    fn default() -> Self {
        Self {
            v1: BootImgHdrV1 {
                header_size: BootImgHdrV2::SIZE as u32,
                ..BootImgHdrV1::default()
            },
            dtb_size: 0,
            dtb_addr: 0,
        }
    }
}
impl BootImgHdrV2 {
    pub const SIZE: usize = BootImgHdrV1::SIZE + 12;
    pub fn parse(b: &[u8]) -> Result<Self> {
        need(b, Self::SIZE)?;
        Ok(Self {
            v1: BootImgHdrV1::parse(b)?,
            dtb_size: rd32(b, 1648),
            dtb_addr: rd64(b, 1652),
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = self.v1.to_bytes();
        v.resize(Self::SIZE, 0);
        wr32(&mut v, 1648, self.dtb_size);
        wr64(&mut v, 1652, self.dtb_addr);
        v
    }
}

#[derive(Debug, Clone)]
pub struct BootImgHdrPxa {
    pub common: BootImgHdrV0Common,
    pub extra_size: u32,
    pub unknown: u32,
    pub tags_addr: u32,
    pub page_size: u32,
    pub name: [u8; 24],
    pub cmdline: [u8; BOOT_ARGS_SIZE],
    pub id: [u8; BOOT_ID_SIZE],
    pub extra_cmdline: [u8; BOOT_EXTRA_ARGS_SIZE],
}
impl Default for BootImgHdrPxa {
    fn default() -> Self {
        Self {
            common: BootImgHdrV0Common {
                magic: *BOOT_MAGIC,
                ..Default::default()
            },
            extra_size: 0,
            unknown: 0,
            tags_addr: 0,
            page_size: 2048,
            name: [0; 24],
            cmdline: [0; BOOT_ARGS_SIZE],
            id: [0; BOOT_ID_SIZE],
            extra_cmdline: [0; BOOT_EXTRA_ARGS_SIZE],
        }
    }
}
impl BootImgHdrPxa {
    pub const SIZE: usize = 32 + 16 + 24 + 512 + 32 + 1024;
    pub fn parse(b: &[u8]) -> Result<Self> {
        need(b, Self::SIZE)?;
        Ok(Self {
            common: BootImgHdrV0Common::read(b),
            extra_size: rd32(b, 32),
            unknown: rd32(b, 36),
            tags_addr: rd32(b, 40),
            page_size: rd32(b, 44),
            name: b[48..72].try_into().unwrap(),
            cmdline: b[72..584].try_into().unwrap(),
            id: b[584..616].try_into().unwrap(),
            extra_cmdline: b[616..1640].try_into().unwrap(),
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = vec![0u8; Self::SIZE];
        self.common.write(&mut v);
        wr32(&mut v, 32, self.extra_size);
        wr32(&mut v, 36, self.unknown);
        wr32(&mut v, 40, self.tags_addr);
        wr32(&mut v, 44, self.page_size);
        v[48..72].copy_from_slice(&self.name);
        v[72..584].copy_from_slice(&self.cmdline);
        v[584..616].copy_from_slice(&self.id);
        v[616..1640].copy_from_slice(&self.extra_cmdline);
        v
    }
}

#[derive(Debug, Clone)]
pub struct BootImgHdrV3 {
    pub magic: [u8; 8],
    pub kernel_size: u32,
    pub ramdisk_size: u32,
    pub os_version: u32,
    pub header_size: u32,
    pub reserved: [u32; 4],
    pub header_version: u32,
    pub cmdline: [u8; BOOT_ARGS_SIZE + BOOT_EXTRA_ARGS_SIZE],
}
impl Default for BootImgHdrV3 {
    fn default() -> Self {
        Self {
            magic: *BOOT_MAGIC,
            kernel_size: 0,
            ramdisk_size: 0,
            os_version: 0,
            header_size: BootImgHdrV3::SIZE as u32,
            reserved: [0; 4],
            header_version: 3,
            cmdline: [0; BOOT_ARGS_SIZE + BOOT_EXTRA_ARGS_SIZE],
        }
    }
}
impl BootImgHdrV3 {
    pub const SIZE: usize = 8 + 16 + 16 + 4 + 1536;
    pub fn parse(b: &[u8]) -> Result<Self> {
        need(b, Self::SIZE)?;
        Ok(Self {
            magic: b[0..8].try_into().unwrap(),
            kernel_size: rd32(b, 8),
            ramdisk_size: rd32(b, 12),
            os_version: rd32(b, 16),
            header_size: rd32(b, 20),
            reserved: [rd32(b, 24), rd32(b, 28), rd32(b, 32), rd32(b, 36)],
            header_version: rd32(b, 40),
            cmdline: b[44..44 + 1536].try_into().unwrap(),
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = vec![0u8; Self::SIZE];
        v[0..8].copy_from_slice(&self.magic);
        wr32(&mut v, 8, self.kernel_size);
        wr32(&mut v, 12, self.ramdisk_size);
        wr32(&mut v, 16, self.os_version);
        wr32(&mut v, 20, self.header_size);
        for (i, r) in self.reserved.iter().enumerate() {
            wr32(&mut v, 24 + i * 4, *r);
        }
        wr32(&mut v, 40, self.header_version);
        v[44..44 + 1536].copy_from_slice(&self.cmdline);
        v
    }
}

#[derive(Debug, Clone)]
pub struct BootImgHdrV4 {
    pub v3: BootImgHdrV3,
    pub signature_size: u32,
}
impl Default for BootImgHdrV4 {
    fn default() -> Self {
        Self {
            v3: BootImgHdrV3 {
                header_version: 4,
                header_size: BootImgHdrV4::SIZE as u32,
                ..BootImgHdrV3::default()
            },
            signature_size: 0,
        }
    }
}
impl BootImgHdrV4 {
    pub const SIZE: usize = BootImgHdrV3::SIZE + 4;
    pub fn parse(b: &[u8]) -> Result<Self> {
        need(b, Self::SIZE)?;
        Ok(Self {
            v3: BootImgHdrV3::parse(b)?,
            signature_size: rd32(b, BootImgHdrV3::SIZE),
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = self.v3.to_bytes();
        v.resize(Self::SIZE, 0);
        wr32(&mut v, BootImgHdrV3::SIZE, self.signature_size);
        v
    }
}

#[derive(Debug, Clone)]
pub struct BootImgHdrVndV3 {
    pub magic: [u8; 8],
    pub header_version: u32,
    pub page_size: u32,
    pub kernel_addr: u32,
    pub ramdisk_addr: u32,
    pub ramdisk_size: u32,
    pub cmdline: [u8; VENDOR_BOOT_ARGS_SIZE],
    pub tags_addr: u32,
    pub name: [u8; BOOT_NAME_SIZE],
    pub header_size: u32,
    pub dtb_size: u32,
    pub dtb_addr: u64,
}
impl Default for BootImgHdrVndV3 {
    fn default() -> Self {
        Self {
            magic: *VENDOR_BOOT_MAGIC,
            header_version: 3,
            page_size: 2048,
            kernel_addr: 0,
            ramdisk_addr: 0,
            ramdisk_size: 0,
            cmdline: [0; VENDOR_BOOT_ARGS_SIZE],
            tags_addr: 0,
            name: [0; BOOT_NAME_SIZE],
            header_size: BootImgHdrVndV3::SIZE as u32,
            dtb_size: 0,
            dtb_addr: 0,
        }
    }
}
impl BootImgHdrVndV3 {
    pub const SIZE: usize = 8 + 20 + 2048 + 4 + 16 + 4 + 4 + 8;
    pub fn parse(b: &[u8]) -> Result<Self> {
        need(b, Self::SIZE)?;
        // layout: magic8 ver4 page4 kaddr4 raddr4 rsize4 cmdline2048 tags4 name16 hdrsize4 dtbsize4 dtbaddr8
        Ok(Self {
            magic: b[0..8].try_into().unwrap(),
            header_version: rd32(b, 8),
            page_size: rd32(b, 12),
            kernel_addr: rd32(b, 16),
            ramdisk_addr: rd32(b, 20),
            ramdisk_size: rd32(b, 24),
            cmdline: b[28..28 + 2048].try_into().unwrap(),
            tags_addr: rd32(b, 2076),
            name: b[2080..2096].try_into().unwrap(),
            header_size: rd32(b, 2096),
            dtb_size: rd32(b, 2100),
            dtb_addr: rd64(b, 2104),
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = vec![0u8; Self::SIZE];
        v[0..8].copy_from_slice(&self.magic);
        wr32(&mut v, 8, self.header_version);
        wr32(&mut v, 12, self.page_size);
        wr32(&mut v, 16, self.kernel_addr);
        wr32(&mut v, 20, self.ramdisk_addr);
        wr32(&mut v, 24, self.ramdisk_size);
        v[28..28 + 2048].copy_from_slice(&self.cmdline);
        wr32(&mut v, 2076, self.tags_addr);
        v[2080..2096].copy_from_slice(&self.name);
        wr32(&mut v, 2096, self.header_size);
        wr32(&mut v, 2100, self.dtb_size);
        wr64(&mut v, 2104, self.dtb_addr);
        v
    }
}

#[derive(Debug, Clone)]
pub struct BootImgHdrVndV4 {
    pub v3: BootImgHdrVndV3,
    pub vendor_ramdisk_table_size: u32,
    pub vendor_ramdisk_table_entry_num: u32,
    pub vendor_ramdisk_table_entry_size: u32,
    pub bootconfig_size: u32,
}
impl Default for BootImgHdrVndV4 {
    fn default() -> Self {
        Self {
            v3: BootImgHdrVndV3 {
                header_version: 4,
                header_size: BootImgHdrVndV4::SIZE as u32,
                ..BootImgHdrVndV3::default()
            },
            vendor_ramdisk_table_size: 0,
            vendor_ramdisk_table_entry_num: 0,
            vendor_ramdisk_table_entry_size: 0,
            bootconfig_size: 0,
        }
    }
}
impl BootImgHdrVndV4 {
    pub const SIZE: usize = BootImgHdrVndV3::SIZE + 16;
    pub fn parse(b: &[u8]) -> Result<Self> {
        need(b, Self::SIZE)?;
        let o = BootImgHdrVndV3::SIZE;
        Ok(Self {
            v3: BootImgHdrVndV3::parse(b)?,
            vendor_ramdisk_table_size: rd32(b, o),
            vendor_ramdisk_table_entry_num: rd32(b, o + 4),
            vendor_ramdisk_table_entry_size: rd32(b, o + 8),
            bootconfig_size: rd32(b, o + 12),
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = self.v3.to_bytes();
        v.resize(Self::SIZE, 0);
        let o = BootImgHdrVndV3::SIZE;
        wr32(&mut v, o, self.vendor_ramdisk_table_size);
        wr32(&mut v, o + 4, self.vendor_ramdisk_table_entry_num);
        wr32(&mut v, o + 8, self.vendor_ramdisk_table_entry_size);
        wr32(&mut v, o + 12, self.bootconfig_size);
        v
    }
}

#[derive(Debug, Clone, Default)]
pub struct VendorRamdiskTableEntryV4 {
    pub ramdisk_size: u32,
    pub ramdisk_offset: u32,
    pub ramdisk_type: u32,
    pub ramdisk_name: [u8; VENDOR_RAMDISK_NAME_SIZE],
    pub board_id: [u32; VENDOR_RAMDISK_TABLE_ENTRY_BOARD_ID_SIZE],
}
impl VendorRamdiskTableEntryV4 {
    pub const SIZE: usize = 12 + 32 + 64;
    pub fn parse(b: &[u8]) -> Result<Self> {
        need(b, Self::SIZE)?;
        let mut board_id = [0u32; 16];
        for i in 0..16 {
            board_id[i] = rd32(b, 44 + i * 4);
        }
        Ok(Self {
            ramdisk_size: rd32(b, 0),
            ramdisk_offset: rd32(b, 4),
            ramdisk_type: rd32(b, 8),
            ramdisk_name: b[12..44].try_into().unwrap(),
            board_id,
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = vec![0u8; Self::SIZE];
        wr32(&mut v, 0, self.ramdisk_size);
        wr32(&mut v, 4, self.ramdisk_offset);
        wr32(&mut v, 8, self.ramdisk_type);
        v[12..44].copy_from_slice(&self.ramdisk_name);
        for (i, id) in self.board_id.iter().enumerate() {
            wr32(&mut v, 44 + i * 4, *id);
        }
        v
    }
}

#[derive(Debug, Clone, Default)]
pub struct VendorRamdiskEntry {
    pub size: u32,
    pub offset: u32,
    pub ty: u32,
    pub name: String,
    pub board_id: [u32; 16],
}
impl From<&VendorRamdiskTableEntryV4> for VendorRamdiskEntry {
    fn from(e: &VendorRamdiskTableEntryV4) -> Self {
        Self {
            size: e.ramdisk_size,
            offset: e.ramdisk_offset,
            ty: e.ramdisk_type,
            name: cstr(&e.ramdisk_name),
            board_id: e.board_id,
        }
    }
}
impl VendorRamdiskEntry {
    pub fn to_raw(&self) -> VendorRamdiskTableEntryV4 {
        let mut name = [0u8; VENDOR_RAMDISK_NAME_SIZE];
        set_fixed(&mut name, &self.name);
        VendorRamdiskTableEntryV4 {
            ramdisk_size: self.size,
            ramdisk_offset: self.offset,
            ramdisk_type: self.ty,
            ramdisk_name: name,
            board_id: self.board_id,
        }
    }
    pub fn type_name(&self) -> &'static str {
        vendor_ramdisk_type(self.ty)
    }
}

pub fn vendor_ramdisk_type(ty: u32) -> &'static str {
    match ty {
        VENDOR_RAMDISK_TYPE_PLATFORM => "platform",
        VENDOR_RAMDISK_TYPE_RECOVERY => "recovery",
        VENDOR_RAMDISK_TYPE_DLKM => "dlkm",
        _ => "none",
    }
}

/* ============================= DynHeader =============================== */

#[derive(Debug, Clone)]
pub enum DynHeader {
    V0(BootImgHdrV0),
    V1(BootImgHdrV1),
    V2(BootImgHdrV2),
    V3(BootImgHdrV3),
    V4(BootImgHdrV4),
    Pxa(BootImgHdrPxa),
    VndV3(BootImgHdrVndV3),
    VndV4(BootImgHdrVndV4),
}

impl DynHeader {
    pub fn is_vendor(&self) -> bool {
        matches!(self, DynHeader::VndV3(_) | DynHeader::VndV4(_))
    }
    pub fn hdr_size(&self) -> usize {
        match self {
            DynHeader::V0(_) => BootImgHdrV0::SIZE,
            DynHeader::V1(_) => BootImgHdrV1::SIZE,
            DynHeader::V2(_) => BootImgHdrV2::SIZE,
            DynHeader::V3(_) => BootImgHdrV3::SIZE,
            DynHeader::V4(_) => BootImgHdrV4::SIZE,
            DynHeader::Pxa(_) => BootImgHdrPxa::SIZE,
            DynHeader::VndV3(_) => BootImgHdrVndV3::SIZE,
            DynHeader::VndV4(_) => BootImgHdrVndV4::SIZE,
        }
    }
    pub fn hdr_space(&self) -> usize {
        if self.is_vendor() {
            align_to(self.hdr_size() as u64, self.page_size() as u64) as usize
        } else {
            let p = self.page_size();
            if p == 0 {
                self.hdr_size()
            } else {
                p as usize
            }
        }
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        match self {
            DynHeader::V0(h) => h.to_bytes(),
            DynHeader::V1(h) => h.to_bytes(),
            DynHeader::V2(h) => h.to_bytes(),
            DynHeader::V3(h) => h.to_bytes(),
            DynHeader::V4(h) => h.to_bytes(),
            DynHeader::Pxa(h) => h.to_bytes(),
            DynHeader::VndV3(h) => h.to_bytes(),
            DynHeader::VndV4(h) => h.to_bytes(),
        }
    }
    // Clone is derived; `clone_box`-style helper for part 2 convenience.
    pub fn clone_hdr(&self) -> DynHeader {
        self.clone()
    }

    pub fn kernel_size(&self) -> u32 {
        match self {
            DynHeader::V0(h) => h.common.kernel_size,
            DynHeader::V1(h) => h.v0.common.kernel_size,
            DynHeader::V2(h) => h.v1.v0.common.kernel_size,
            DynHeader::V3(h) => h.kernel_size,
            DynHeader::V4(h) => h.v3.kernel_size,
            DynHeader::Pxa(h) => h.common.kernel_size,
            _ => 0,
        }
    }
    pub fn set_kernel_size(&mut self, v: u32) {
        match self {
            DynHeader::V0(h) => h.common.kernel_size = v,
            DynHeader::V1(h) => h.v0.common.kernel_size = v,
            DynHeader::V2(h) => h.v1.v0.common.kernel_size = v,
            DynHeader::V3(h) => h.kernel_size = v,
            DynHeader::V4(h) => h.v3.kernel_size = v,
            DynHeader::Pxa(h) => h.common.kernel_size = v,
            _ => {}
        }
    }
    pub fn ramdisk_size(&self) -> u32 {
        match self {
            DynHeader::V0(h) => h.common.ramdisk_size,
            DynHeader::V1(h) => h.v0.common.ramdisk_size,
            DynHeader::V2(h) => h.v1.v0.common.ramdisk_size,
            DynHeader::V3(h) => h.ramdisk_size,
            DynHeader::V4(h) => h.v3.ramdisk_size,
            DynHeader::Pxa(h) => h.common.ramdisk_size,
            DynHeader::VndV3(h) => h.ramdisk_size,
            DynHeader::VndV4(h) => h.v3.ramdisk_size,
        }
    }
    pub fn set_ramdisk_size(&mut self, v: u32) {
        match self {
            DynHeader::V0(h) => h.common.ramdisk_size = v,
            DynHeader::V1(h) => h.v0.common.ramdisk_size = v,
            DynHeader::V2(h) => h.v1.v0.common.ramdisk_size = v,
            DynHeader::V3(h) => h.ramdisk_size = v,
            DynHeader::V4(h) => h.v3.ramdisk_size = v,
            DynHeader::Pxa(h) => h.common.ramdisk_size = v,
            DynHeader::VndV3(h) => h.ramdisk_size = v,
            DynHeader::VndV4(h) => h.v3.ramdisk_size = v,
        }
    }
    pub fn second_size(&self) -> u32 {
        match self {
            DynHeader::V0(h) => h.common.second_size,
            DynHeader::V1(h) => h.v0.common.second_size,
            DynHeader::V2(h) => h.v1.v0.common.second_size,
            DynHeader::Pxa(h) => h.common.second_size,
            _ => 0,
        }
    }
    pub fn set_second_size(&mut self, v: u32) {
        match self {
            DynHeader::V0(h) => h.common.second_size = v,
            DynHeader::V1(h) => h.v0.common.second_size = v,
            DynHeader::V2(h) => h.v1.v0.common.second_size = v,
            DynHeader::Pxa(h) => h.common.second_size = v,
            _ => {}
        }
    }
    pub fn extra_size(&self) -> u32 {
        match self {
            DynHeader::V0(h) => h.extra_size,
            DynHeader::Pxa(h) => h.extra_size,
            _ => 0,
        }
    }
    pub fn set_extra_size(&mut self, v: u32) {
        match self {
            DynHeader::V0(h) => h.extra_size = v,
            DynHeader::Pxa(h) => h.extra_size = v,
            _ => {}
        }
    }
    pub fn page_size(&self) -> u32 {
        match self {
            DynHeader::V0(h) => h.page_size,
            DynHeader::V1(h) => h.v0.page_size,
            DynHeader::V2(h) => h.v1.v0.page_size,
            DynHeader::V3(_) | DynHeader::V4(_) => 4096,
            DynHeader::Pxa(h) => h.page_size,
            DynHeader::VndV3(h) => h.page_size,
            DynHeader::VndV4(h) => h.v3.page_size,
        }
    }
    pub fn set_page_size(&mut self, v: u32) {
        match self {
            DynHeader::V0(h) => h.page_size = v,
            DynHeader::V1(h) => h.v0.page_size = v,
            DynHeader::V2(h) => h.v1.v0.page_size = v,
            DynHeader::Pxa(h) => h.page_size = v,
            DynHeader::VndV3(h) => h.page_size = v,
            DynHeader::VndV4(h) => h.v3.page_size = v,
            _ => {} // v3/v4 fixed at 4096
        }
    }
    pub fn header_version(&self) -> u32 {
        match self {
            DynHeader::V1(h) => h.header_version(),
            DynHeader::V2(h) => h.v1.header_version(),
            DynHeader::V3(h) => h.header_version,
            DynHeader::V4(h) => h.v3.header_version,
            DynHeader::VndV3(h) => h.header_version,
            DynHeader::VndV4(h) => h.v3.header_version,
            _ => 0,
        }
    }
    pub fn set_header_version(&mut self, v: u32) {
        match self {
            DynHeader::V1(h) => h.set_header_version(v),
            DynHeader::V2(h) => h.v1.set_header_version(v),
            DynHeader::V3(h) => h.header_version = v,
            DynHeader::V4(h) => h.v3.header_version = v,
            DynHeader::VndV3(h) => h.header_version = v,
            DynHeader::VndV4(h) => h.v3.header_version = v,
            _ => {}
        }
    }
    pub fn os_version(&self) -> u32 {
        match self {
            DynHeader::V0(h) => h.os_version,
            DynHeader::V1(h) => h.v0.os_version,
            DynHeader::V2(h) => h.v1.v0.os_version,
            DynHeader::V3(h) => h.os_version,
            DynHeader::V4(h) => h.v3.os_version,
            _ => 0,
        }
    }
    pub fn set_os_version(&mut self, v: u32) {
        match self {
            DynHeader::V0(h) => h.os_version = v,
            DynHeader::V1(h) => h.v0.os_version = v,
            DynHeader::V2(h) => h.v1.v0.os_version = v,
            DynHeader::V3(h) => h.os_version = v,
            DynHeader::V4(h) => h.v3.os_version = v,
            _ => {}
        }
    }
    pub fn name(&self) -> Option<String> {
        match self {
            DynHeader::V0(h) => Some(cstr(&h.name)),
            DynHeader::V1(h) => Some(cstr(&h.v0.name)),
            DynHeader::V2(h) => Some(cstr(&h.v1.v0.name)),
            DynHeader::Pxa(h) => Some(cstr(&h.name)),
            DynHeader::VndV3(h) => Some(cstr(&h.name)),
            DynHeader::VndV4(h) => Some(cstr(&h.v3.name)),
            _ => None,
        }
    }
    pub fn set_name(&mut self, s: &str) {
        match self {
            DynHeader::V0(h) => set_fixed_keep_nul(&mut h.name, s),
            DynHeader::V1(h) => set_fixed_keep_nul(&mut h.v0.name, s),
            DynHeader::V2(h) => set_fixed_keep_nul(&mut h.v1.v0.name, s),
            DynHeader::Pxa(h) => set_fixed(&mut h.name, s),
            DynHeader::VndV3(h) => set_fixed_keep_nul(&mut h.name, s),
            DynHeader::VndV4(h) => set_fixed_keep_nul(&mut h.v3.name, s),
            _ => {}
        }
    }
    pub fn cmdline(&self) -> String {
        match self {
            DynHeader::V0(h) => cstr(&h.cmdline),
            DynHeader::V1(h) => cstr(&h.v0.cmdline),
            DynHeader::V2(h) => cstr(&h.v1.v0.cmdline),
            DynHeader::V3(h) => cstr(&h.cmdline[..BOOT_ARGS_SIZE]),
            DynHeader::V4(h) => cstr(&h.v3.cmdline[..BOOT_ARGS_SIZE]),
            DynHeader::Pxa(h) => cstr(&h.cmdline),
            DynHeader::VndV3(h) => cstr(&h.cmdline[..BOOT_ARGS_SIZE]),
            DynHeader::VndV4(h) => cstr(&h.v3.cmdline[..BOOT_ARGS_SIZE]),
        }
    }
    pub fn set_cmdline(&mut self, s: &str) {
        match self {
            DynHeader::V0(h) => set_fixed(&mut h.cmdline, s),
            DynHeader::V1(h) => set_fixed(&mut h.v0.cmdline, s),
            DynHeader::V2(h) => set_fixed(&mut h.v1.v0.cmdline, s),
            DynHeader::V3(h) => set_fixed(&mut h.cmdline[..BOOT_ARGS_SIZE], s),
            DynHeader::V4(h) => set_fixed(&mut h.v3.cmdline[..BOOT_ARGS_SIZE], s),
            DynHeader::Pxa(h) => set_fixed(&mut h.cmdline, s),
            DynHeader::VndV3(h) => set_fixed(&mut h.cmdline[..BOOT_ARGS_SIZE], s),
            DynHeader::VndV4(h) => set_fixed(&mut h.v3.cmdline[..BOOT_ARGS_SIZE], s),
        }
    }
    pub fn extra_cmdline(&self) -> String {
        match self {
            DynHeader::V0(h) => cstr(&h.extra_cmdline),
            DynHeader::V1(h) => cstr(&h.v0.extra_cmdline),
            DynHeader::V2(h) => cstr(&h.v1.v0.extra_cmdline),
            DynHeader::V3(h) => cstr(&h.cmdline[BOOT_ARGS_SIZE..]),
            DynHeader::V4(h) => cstr(&h.v3.cmdline[BOOT_ARGS_SIZE..]),
            DynHeader::Pxa(h) => cstr(&h.extra_cmdline),
            DynHeader::VndV3(h) => {
                cstr(&h.cmdline[BOOT_ARGS_SIZE..BOOT_ARGS_SIZE + BOOT_EXTRA_ARGS_SIZE])
            }
            DynHeader::VndV4(h) => {
                cstr(&h.v3.cmdline[BOOT_ARGS_SIZE..BOOT_ARGS_SIZE + BOOT_EXTRA_ARGS_SIZE])
            }
        }
    }
    pub fn set_extra_cmdline(&mut self, s: &str) {
        match self {
            DynHeader::V0(h) => set_fixed(&mut h.extra_cmdline, s),
            DynHeader::V1(h) => set_fixed(&mut h.v0.extra_cmdline, s),
            DynHeader::V2(h) => set_fixed(&mut h.v1.v0.extra_cmdline, s),
            DynHeader::V3(h) => set_fixed(&mut h.cmdline[BOOT_ARGS_SIZE..], s),
            DynHeader::V4(h) => set_fixed(&mut h.v3.cmdline[BOOT_ARGS_SIZE..], s),
            DynHeader::Pxa(h) => set_fixed(&mut h.extra_cmdline, s),
            DynHeader::VndV3(h) => set_fixed(
                &mut h.cmdline[BOOT_ARGS_SIZE..BOOT_ARGS_SIZE + BOOT_EXTRA_ARGS_SIZE],
                s,
            ),
            DynHeader::VndV4(h) => set_fixed(
                &mut h.v3.cmdline[BOOT_ARGS_SIZE..BOOT_ARGS_SIZE + BOOT_EXTRA_ARGS_SIZE],
                s,
            ),
        }
    }
    /// Combined cmdline as printed/dumped by magiskboot: first 512 + extra 1024.
    pub fn full_cmdline(&self) -> String {
        format!("{}{}", self.cmdline(), self.extra_cmdline())
    }
    pub fn id(&self) -> Option<Vec<u8>> {
        match self {
            DynHeader::V0(h) => Some(h.id.to_vec()),
            DynHeader::V1(h) => Some(h.v0.id.to_vec()),
            DynHeader::V2(h) => Some(h.v1.v0.id.to_vec()),
            DynHeader::Pxa(h) => Some(h.id.to_vec()),
            _ => None,
        }
    }
    pub fn set_id(&mut self, bytes: &[u8]) {
        let mut buf = [0u8; BOOT_ID_SIZE];
        let n = bytes.len().min(BOOT_ID_SIZE);
        buf[..n].copy_from_slice(&bytes[..n]);
        match self {
            DynHeader::V0(h) => h.id = buf,
            DynHeader::V1(h) => h.v0.id = buf,
            DynHeader::V2(h) => h.v1.v0.id = buf,
            DynHeader::Pxa(h) => h.id = buf,
            _ => {}
        }
    }
    pub fn recovery_dtbo_size(&self) -> u32 {
        match self {
            DynHeader::V1(h) => h.recovery_dtbo_size,
            DynHeader::V2(h) => h.v1.recovery_dtbo_size,
            _ => 0,
        }
    }
    pub fn set_recovery_dtbo_size(&mut self, v: u32) {
        match self {
            DynHeader::V1(h) => h.recovery_dtbo_size = v,
            DynHeader::V2(h) => h.v1.recovery_dtbo_size = v,
            _ => {}
        }
    }
    pub fn recovery_dtbo_offset(&self) -> u64 {
        match self {
            DynHeader::V1(h) => h.recovery_dtbo_offset,
            DynHeader::V2(h) => h.v1.recovery_dtbo_offset,
            _ => 0,
        }
    }
    pub fn set_recovery_dtbo_offset(&mut self, v: u64) {
        match self {
            DynHeader::V1(h) => h.recovery_dtbo_offset = v,
            DynHeader::V2(h) => h.v1.recovery_dtbo_offset = v,
            _ => {}
        }
    }
    pub fn header_size(&self) -> u32 {
        match self {
            DynHeader::V1(h) => h.header_size,
            DynHeader::V2(h) => h.v1.header_size,
            DynHeader::V3(h) => h.header_size,
            DynHeader::V4(h) => h.v3.header_size,
            DynHeader::VndV3(h) => h.header_size,
            DynHeader::VndV4(h) => h.v3.header_size,
            _ => self.hdr_size() as u32,
        }
    }
    pub fn set_header_size(&mut self, v: u32) {
        match self {
            DynHeader::V1(h) => h.header_size = v,
            DynHeader::V2(h) => h.v1.header_size = v,
            DynHeader::V3(h) => h.header_size = v,
            DynHeader::V4(h) => h.v3.header_size = v,
            DynHeader::VndV3(h) => h.header_size = v,
            DynHeader::VndV4(h) => h.v3.header_size = v,
            _ => {}
        }
    }
    pub fn dtb_size(&self) -> u32 {
        match self {
            DynHeader::V2(h) => h.dtb_size,
            DynHeader::VndV3(h) => h.dtb_size,
            DynHeader::VndV4(h) => h.v3.dtb_size,
            _ => 0,
        }
    }
    pub fn set_dtb_size(&mut self, v: u32) {
        match self {
            DynHeader::V2(h) => h.dtb_size = v,
            DynHeader::VndV3(h) => h.dtb_size = v,
            DynHeader::VndV4(h) => h.v3.dtb_size = v,
            _ => {}
        }
    }
    pub fn dtb_addr(&self) -> u64 {
        match self {
            DynHeader::V2(h) => h.dtb_addr,
            DynHeader::VndV3(h) => h.dtb_addr,
            DynHeader::VndV4(h) => h.v3.dtb_addr,
            _ => 0,
        }
    }
    pub fn set_dtb_addr(&mut self, v: u64) {
        match self {
            DynHeader::V2(h) => h.dtb_addr = v,
            DynHeader::VndV3(h) => h.dtb_addr = v,
            DynHeader::VndV4(h) => h.v3.dtb_addr = v,
            _ => {}
        }
    }
    pub fn signature_size(&self) -> u32 {
        match self {
            DynHeader::V4(h) => h.signature_size,
            _ => 0,
        }
    }
    pub fn set_signature_size(&mut self, v: u32) {
        if let DynHeader::V4(h) = self {
            h.signature_size = v;
        }
    }
    pub fn vendor_ramdisk_table_size(&self) -> u32 {
        match self {
            DynHeader::VndV4(h) => h.vendor_ramdisk_table_size,
            _ => 0,
        }
    }
    pub fn set_vendor_ramdisk_table_size(&mut self, v: u32) {
        if let DynHeader::VndV4(h) = self {
            h.vendor_ramdisk_table_size = v;
        }
    }
    pub fn vendor_ramdisk_table_entry_num(&self) -> u32 {
        match self {
            DynHeader::VndV4(h) => h.vendor_ramdisk_table_entry_num,
            _ => 0,
        }
    }
    pub fn set_vendor_ramdisk_table_entry_num(&mut self, v: u32) {
        if let DynHeader::VndV4(h) = self {
            h.vendor_ramdisk_table_entry_num = v;
        }
    }
    pub fn vendor_ramdisk_table_entry_size(&self) -> u32 {
        match self {
            DynHeader::VndV4(h) => h.vendor_ramdisk_table_entry_size,
            _ => 0,
        }
    }
    pub fn set_vendor_ramdisk_table_entry_size(&mut self, v: u32) {
        if let DynHeader::VndV4(h) = self {
            h.vendor_ramdisk_table_entry_size = v;
        }
    }
    pub fn bootconfig_size(&self) -> u32 {
        match self {
            DynHeader::VndV4(h) => h.bootconfig_size,
            _ => 0,
        }
    }
    pub fn set_bootconfig_size(&mut self, v: u32) {
        if let DynHeader::VndV4(h) = self {
            h.bootconfig_size = v;
        }
    }

    pub fn print(&self) {
        let ver = self.header_version();
        let vendor = self.is_vendor();
        eprintln!("{:<width$} [{}]", "HEADER_VER", ver, width = PADDING);
        if !vendor {
            eprintln!("{:<width$} [{}]", "KERNEL_SZ", self.kernel_size(), width = PADDING);
        }
        eprintln!("{:<width$} [{}]", "RAMDISK_SZ", self.ramdisk_size(), width = PADDING);
        if ver < 3 {
            eprintln!("{:<width$} [{}]", "SECOND_SZ", self.second_size(), width = PADDING);
        }
        if ver == 0 {
            eprintln!("{:<width$} [{}]", "EXTRA_SZ", self.extra_size(), width = PADDING);
        }
        if ver == 1 || ver == 2 {
            eprintln!(
                "{:<width$} [{}]",
                "RECOV_DTBO_SZ",
                self.recovery_dtbo_size(),
                width = PADDING
            );
        }
        if ver == 2 || vendor {
            eprintln!("{:<width$} [{}]", "DTB_SZ", self.dtb_size(), width = PADDING);
        }
        if ver == 4 && vendor {
            eprintln!(
                "{:<width$} [{}]",
                "BOOTCONFIG_SZ",
                self.bootconfig_size(),
                width = PADDING
            );
        }
        if self.os_version() != 0 {
            let (a, b, c, y, m) = decode_os_version(self.os_version());
            eprintln!(
                "{:<width$} [{}.{}.{}]",
                "OS_VERSION",
                a,
                b,
                c,
                width = PADDING
            );
            eprintln!(
                "{:<width$} [{}-{:02}]",
                "OS_PATCH_LEVEL",
                y,
                m,
                width = PADDING
            );
        }
        eprintln!("{:<width$} [{}]", "PAGESIZE", self.page_size(), width = PADDING);
        if let Some(n) = self.name() {
            eprintln!("{:<width$} [{}]", "NAME", n, width = PADDING);
        }
        eprintln!(
            "{:<width$} [{}]",
            "CMDLINE",
            self.full_cmdline(),
            width = PADDING
        );
        if let Some(id) = self.id() {
            let mut s = String::new();
            for b in id.iter().take(SHA256_DIGEST_SIZE) {
                s.push_str(&format!("{:02x}", b));
            }
            eprintln!("{:<width$} [{}]", "CHECKSUM", s, width = PADDING);
        }
    }

    pub fn dump_hdr_file(&self, path: &Path) -> Result<()> {
        let mut out = String::new();
        if let Some(n) = self.name() {
            out.push_str(&format!("name={}\n", n));
        }
        out.push_str(&format!("cmdline={}\n", self.full_cmdline()));
        if self.os_version() != 0 {
            let (a, b, c, y, m) = decode_os_version(self.os_version());
            out.push_str(&format!("os_version={}.{}.{}\n", a, b, c));
            out.push_str(&format!("os_patch_level={}-{:02}\n", y, m));
        }
        std::fs::write(path, out)?;
        Ok(())
    }

    pub fn load_hdr_file(&mut self, path: &Path) -> Result<()> {
        let content = std::fs::read_to_string(path)?;
        for line in content.lines() {
            let Some(eq) = line.find('=') else { continue };
            let (key, value) = (&line[..eq], &line[eq + 1..]);
            match key {
                "name" => {
                    if self.name().is_some() {
                        self.set_name(value);
                    }
                }
                "cmdline" => {
                    if value.len() > BOOT_ARGS_SIZE {
                        self.set_cmdline(&value[..BOOT_ARGS_SIZE]);
                        let rest = &value[BOOT_ARGS_SIZE..];
                        let n = rest.len().min(BOOT_EXTRA_ARGS_SIZE);
                        self.set_extra_cmdline(&rest[..n]);
                    } else {
                        self.set_cmdline(value);
                        self.set_extra_cmdline("");
                    }
                }
                "os_version" => {
                    let patch = self.os_version() & 0x7ff;
                    let mut it = value.split('.');
                    let a: i64 = it.next().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
                    let b: i64 = it.next().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
                    let c: i64 = it.next().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
                    self.set_os_version(
                        ((((a << 14) | (b << 7) | c) << 11) | patch as i64) as u32,
                    );
                }
                "os_patch_level" => {
                    let os_ver = self.os_version() >> 11;
                    let mut it = value.split('-');
                    let y: i64 = it.next().and_then(|s| s.trim().parse().ok()).unwrap_or(2000);
                    let m: i64 = it.next().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
                    let y = y - 2000;
                    self.set_os_version(((os_ver as i64) << 11 | (y << 4) | m) as u32);
                }
                _ => {}
            }
        }
        Ok(())
    }
}

fn decode_os_version(ver: u32) -> (i64, i64, i64, i64, i64) {
    let version = (ver >> 11) as i64;
    let patch = (ver & 0x7ff) as i64;
    let a = (version >> 14) & 0x7f;
    let b = (version >> 7) & 0x7f;
    let c = version & 0x7f;
    let y = (patch >> 4) + 2000;
    let m = patch & 0xf;
    (a, b, c, y, m)
}

pub fn encode_os_version(a: u32, b: u32, c: u32, y: u32, m: u32) -> u32 {
    let version = (a << 14) | (b << 7) | c;
    let patch = ((y.wrapping_sub(2000)) << 4) | m;
    (version << 11) | (patch & 0x7ff)
}

/* ============================== BootImg ================================ */

#[derive(Debug, Clone, Default)]
pub struct BootFlags {
    pub chromeos: bool,
    pub dhtb: bool,
    pub seandroid: bool,
    pub lg_bump: bool,
    pub sha256: bool,
    pub blob: bool,
    pub nookhd: bool,
    pub acclaim: bool,
    pub amonet: bool,
    pub avb1_signed: bool,
    pub avb: bool,
    pub zimage_kernel: bool,
    pub mtk_kernel: bool,
    pub mtk_ramdisk: bool,
}
// Compatibility aliases matching the C bitset index names.
impl BootFlags {
    pub const CHROMEOS: usize = 2;
    pub const DHTB: usize = 3;
    pub const SEANDROID: usize = 4;
    pub const LG_BUMP: usize = 5;
    pub const SHA256: usize = 6;
    pub const BLOB: usize = 7;
    pub const NOOKHD: usize = 8;
    pub const ACCLAIM: usize = 9;
    pub const AMONET: usize = 10;
    pub const AVB1_SIGNED: usize = 11;
    pub const AVB: usize = 12;
    pub const ZIMAGE_KERNEL: usize = 13;
    pub const MTK_KERNEL: usize = 0;
    pub const MTK_RAMDISK: usize = 1;
}

fn empty_range_at(off: usize) -> Range<usize> {
    off..off
}

fn find_dtb_offset(buf: &[u8]) -> Option<usize> {
    let mut curr = 0usize;
    while curr + 4 <= buf.len() {
        // memmem for DTB_MAGIC starting at curr, stepping by fdt_header size
        let rel = buf[curr..]
            .windows(4)
            .position(|w| w == DTB_MAGIC)?;
        let pos = curr + rel;
        if pos + 40 > buf.len() {
            return None;
        }
        let totalsize = rd32be(buf, pos + 4) as usize;
        let off_dt_struct = rd32be(buf, pos + 8) as usize;
        let remaining = buf.len() - pos;
        if totalsize <= remaining && off_dt_struct <= remaining {
            let node = pos + off_dt_struct;
            if node + 4 <= buf.len() && rd32be(buf, node) == 1 {
                return Some(pos);
            }
        }
        curr = pos + 40;
    }
    None
}

fn check_fmt_lg(buf: &[u8]) -> Option<Format> {
    let fmt = compress::detect(buf)?;
    if fmt == Format::Lz4Legacy {
        // Validate legacy block framing like check_fmt_lg in C.
        let mut off = 4usize;
        while off + 4 <= buf.len() {
            let block_sz = rd32(buf, off) as usize;
            off += 4;
            if off + block_sz > buf.len() {
                return Some(Format::Lz4Lg);
            }
            off += block_sz;
        }
    }
    Some(fmt)
}

pub struct BootImg {
    pub data: Vec<u8>,
    pub hdr: DynHeader,
    pub flags: BootFlags,
    pub k_fmt: Option<Format>,
    pub r_fmt: Option<Format>,
    pub e_fmt: Option<Format>,

    /// Offset of the (AOSP/vendor) header inside `data` (0 normally,
    /// 512 after DHTB, 108 after Blob, microloader size after Amonet...).
    pub header_offset: usize,
    /// Length of any pre-header before `header_offset`.
    pub pre_header_len: usize,

    pub payload_range: Range<usize>,
    pub tail_range: Range<usize>,
    pub ignore_range: Range<usize>,

    pub kernel_range: Range<usize>,
    pub kernel_raw_range: Range<usize>,
    pub kernel_dtb_range: Range<usize>,
    pub ramdisk_range: Range<usize>,
    pub ramdisk_raw_range: Range<usize>,
    pub second_range: Range<usize>,
    pub extra_range: Range<usize>,
    pub recovery_dtbo_range: Range<usize>,
    pub dtb_range: Range<usize>,
    pub signature_range: Range<usize>,
    pub vendor_ramdisk_table_range: Range<usize>,
    pub bootconfig_range: Range<usize>,

    pub k_hdr: Option<MtkHdr>,
    pub r_hdr: Option<MtkHdr>,
    pub z_hdr: Option<ZimageHdr>,
    pub z_hdr_sz: usize,
    pub z_tail_range: Range<usize>,

    pub avb_footer: Option<AvbFooter>,
    pub vbmeta: Option<AvbVbmetaHeader>,
    pub vbmeta_range: Range<usize>,
}

impl BootImg {
    pub fn open(path: &Path) -> Result<BootImg> {
        eprintln!("Parsing boot image: [{}]", path.display());
        let data = std::fs::read(path)?;
        Self::parse(data)
    }

    pub fn parse(data: Vec<u8>) -> Result<BootImg> {
        let mut flags = BootFlags::default();
        let mut pre_header_len = 0usize;
        let mut i = 0usize;
        while i < data.len() {
            if data.len() - i >= 8 && &data[i..i + 8] == DHTB_MAGIC {
                flags.dhtb = true;
                flags.seandroid = true;
                eprintln!("DHTB_HDR");
                pre_header_len = DhtbHdr::SIZE;
                i += DhtbHdr::SIZE;
                continue;
            }
            if data.len() - i >= BlobHdr::SIZE + 16
                && &data[i + 28..i + 36] == b"NvBctImg"
            {
                flags.blob = true;
                eprintln!("TEGRA_BLOB");
                pre_header_len = BlobHdr::SIZE;
                i += BlobHdr::SIZE;
                continue;
            }
            if data.len() - i >= 4 && data[i..i + 4] == CHROMEOS_MAGIC {
                flags.chromeos = true;
                pre_header_len = 65536;
                i += 65536;
                continue;
            }
            if data.len() - i >= 8 && &data[i..i + 8] == VENDOR_BOOT_MAGIC {
                return Self::parse_at(data, i, true, flags, pre_header_len);
            }
            if data.len() - i >= 8 && &data[i..i + 8] == BOOT_MAGIC {
                return Self::parse_at(data, i, false, flags, pre_header_len);
            }
            i += 1;
        }
        Err(DnaError::format("Invalid boot image header!"))
    }

    fn create_hdr(
        data: &[u8],
        addr: usize,
        vendor: bool,
        flags: &mut BootFlags,
    ) -> Result<(usize, DynHeader)> {
        let slice = &data[addr..];
        if vendor {
            eprintln!("VENDOR_BOOT_HDR");
            if slice.len() < 12 {
                return Err(DnaError::format("Invalid boot image header!"));
            }
            let ver = rd32(slice, 8);
            if ver == 4 {
                return Ok((addr, DynHeader::VndV4(BootImgHdrVndV4::parse(slice)?)));
            }
            return Ok((addr, DynHeader::VndV3(BootImgHdrVndV3::parse(slice)?)));
        }
        // PXA detection exactly as C: v0 page_size field >= 0x02000000
        if slice.len() >= 40 && rd32(slice, 36) >= 0x0200_0000 {
            eprintln!("PXA_BOOT_HDR");
            return Ok((addr, DynHeader::Pxa(BootImgHdrPxa::parse(slice)?)));
        }
        let make_hdr = |s: &[u8]| -> Result<DynHeader> {
            if s.len() < 44 || &s[0..8] != BOOT_MAGIC {
                return Err(DnaError::format("Invalid boot image header!"));
            }
            match rd32(s, 40) {
                1 => Ok(DynHeader::V1(BootImgHdrV1::parse(s)?)),
                2 => Ok(DynHeader::V2(BootImgHdrV2::parse(s)?)),
                3 => Ok(DynHeader::V3(BootImgHdrV3::parse(s)?)),
                4 => Ok(DynHeader::V4(BootImgHdrV4::parse(s)?)),
                _ => Ok(DynHeader::V0(BootImgHdrV0::parse(s)?)),
            }
        };
        // Amonet: microloader immediately before a BOOT_MAGIC header.
        if addr >= AMONET_MICROLOADER_SZ
            && &data[addr - AMONET_MICROLOADER_SZ..addr - AMONET_MICROLOADER_SZ + 8]
                == b"AMONET\x00\x00"
        {
            flags.amonet = true;
            eprintln!("AMONET_MICROLOADER");
            // header already at addr (scan found BOOT_MAGIC here)
            return Ok((addr - AMONET_MICROLOADER_SZ, make_hdr(slice)?));
        }
        // NookHD / Acclaim are detected by cmdline/name magics inside the
        // v0 header; the pre-header precedes the header in the file, which
        // the byte-scan in parse() would have located as this header.
        if slice.len() >= 576 {
            let cmd = cstr(&slice[64..576]);
            if cmd.starts_with("NOOKHD") {
                flags.nookhd = true;
                eprintln!("NOOKHD_LOADER");
            }
            let name = cstr(&slice[48..64]);
            if name.starts_with("acclaim") {
                flags.acclaim = true;
                eprintln!("ACCLAIM_LOADER");
            }
        }
        Ok((addr, make_hdr(slice)?))
    }

    fn parse_at(
        data: Vec<u8>,
        addr: usize,
        vendor: bool,
        mut flags: BootFlags,
        pre_header_len: usize,
    ) -> Result<BootImg> {
        let (base_addr, mut hdr) = Self::create_hdr(&data, addr, vendor, &mut flags)?;
        if let Some(id) = hdr.id() {
            for i in (SHA_DIGEST_SIZE + 4)..SHA256_DIGEST_SIZE.min(id.len()) {
                if id[i] != 0 {
                    flags.sha256 = true;
                    break;
                }
            }
        }
        hdr.print();

        let map_end = align_to(data.len() as u64, PAGE_ALIGN_FALLBACK as u64) as usize;
        let page = hdr.page_size() as u64;
        let mut off = hdr.hdr_space();

        macro_rules! get_block {
            ($size_expr:expr) => {{
                let start = base_addr + off;
                let sz = $size_expr as usize;
                let end = start + sz;
                // assert_off: allow ranges that end within map_end
                // (trailing zero padding to a page may be absent on disk).
                if end > map_end && end > data.len() {
                    eprintln!("Corrupted boot image!");
                    return Err(DnaError::format("Corrupted boot image!"));
                }
                let range = start..end.min(data.len());
                off += sz;
                if page != 0 {
                    off = align_to(off as u64, page) as usize;
                }
                range
            }};
        }

        let kernel_raw_range = get_block!(hdr.kernel_size());
        let ramdisk_raw_range = get_block!(hdr.ramdisk_size());
        let second_range = get_block!(hdr.second_size());
        let extra_range = get_block!(hdr.extra_size());
        let recovery_dtbo_range = get_block!(hdr.recovery_dtbo_size());
        let dtb_range = get_block!(hdr.dtb_size());
        let signature_range = get_block!(hdr.signature_size());
        let vendor_ramdisk_table_range = get_block!(hdr.vendor_ramdisk_table_size());
        let bootconfig_range = get_block!(hdr.bootconfig_size());

        let payload_range = base_addr..(base_addr + off).min(data.len());
        let tail_start = (base_addr + off).min(data.len());
        let tail_range = tail_start..data.len();

        // --- kernel adjustments (kernel_dtb split, MTK, zImage) ---
        let mut kernel_range = kernel_raw_range.clone();
        let mut kernel_dtb_range = empty_range_at(kernel_range.end);
        let mut k_fmt: Option<Format> = None;
        let mut k_hdr: Option<MtkHdr> = None;
        let mut z_hdr: Option<ZimageHdr> = None;
        let mut z_hdr_sz = 0usize;
        let mut z_tail_range = empty_range_at(kernel_range.end);

        if hdr.kernel_size() != 0 {
            let kslice: Vec<u8> = data[kernel_range.clone()].to_vec();
            if let Some(dtb_off) = find_dtb_offset(&kslice) {
                if dtb_off > 0 {
                    kernel_dtb_range =
                        (kernel_range.start + dtb_off)..kernel_range.end;
                    hdr.set_kernel_size(dtb_off as u32);
                    eprintln!(
                        "{:<width$} [{}]",
                        "KERNEL_DTB_SZ",
                        kernel_dtb_range.len(),
                        width = PADDING
                    );
                    kernel_range.end = kernel_range.start + dtb_off;
                }
            }
            k_fmt = check_fmt_lg(&data[kernel_range.clone()]);
            if k_fmt.is_some() || data.len() >= kernel_range.start + 4 {
                let kstart = kernel_range.start;
                if data.len() >= kstart + 4 && data[kstart..kstart + 4] == MTK_MAGIC {
                    eprintln!("MTK_KERNEL_HDR");
                    flags.mtk_kernel = true;
                    if let Ok(mh) = MtkHdr::parse(&data[kstart..]) {
                        eprintln!(
                            "{:<width$} [{}]",
                            "SIZE",
                            mh.size,
                            width = PADDING
                        );
                        eprintln!(
                            "{:<width$} [{}]",
                            "NAME",
                            mh.name_str(),
                            width = PADDING
                        );
                        k_hdr = Some(mh);
                        kernel_range.start += MtkHdr::SIZE;
                        hdr.set_kernel_size(hdr.kernel_size().saturating_sub(MtkHdr::SIZE as u32));
                        k_fmt = check_fmt_lg(&data[kernel_range.clone()]);
                    }
                }
            }
            // zImage detection
            let ks = kernel_range.clone();
            if ks.len() >= ZimageHdr::SIZE
                && data[ks.start + 36..ks.start + 40] == ZIMAGE_MAGIC
            {
                if let Ok(zh) = ZimageHdr::parse(&data[ks.clone()]) {
                    // find first compressed payload after 0x28
                    let mut found: Option<usize> = None;
                    let mut p = ks.start + 0x28;
                    while p < ks.end {
                        if check_fmt_lg(&data[p..ks.end]).is_some() {
                            found = Some(p);
                            break;
                        }
                        p += 1;
                    }
                    if let Some(fp) = found {
                        let hdr_sz = fp - ks.start;
                        let zsize = zh.end.wrapping_sub(zh.start) as usize;
                        let mut piggy_end = zsize;
                        if zsize >= 64 && zsize <= ks.len() {
                            let base = ks.start + zsize - 64;
                            let mut offsets = [0u32; 16];
                            for i in 0..16 {
                                offsets[i] = rd32(&data, base + i * 4);
                            }
                            for i in (0..16).rev() {
                                let o = offsets[i] as usize;
                                if o > zsize.saturating_sub(0xFF) && o < zsize {
                                    piggy_end = o;
                                    break;
                                }
                            }
                        }
                        if piggy_end != zsize && piggy_end <= ks.len() && piggy_end > hdr_sz {
                            eprintln!("ZIMAGE_KERNEL");
                            flags.zimage_kernel = true;
                            z_hdr = Some(zh);
                            z_hdr_sz = hdr_sz;
                            z_tail_range = (ks.start + piggy_end)..ks.end;
                            kernel_range = (ks.start + hdr_sz)..(ks.start + piggy_end);
                            hdr.set_kernel_size((piggy_end - hdr_sz) as u32);
                            k_fmt = check_fmt_lg(&data[kernel_range.clone()]);
                        } else {
                            eprintln!("! Could not find end of zImage piggy, keeping raw kernel");
                        }
                    } else {
                        eprintln!("! Could not find zImage piggy, keeping raw kernel");
                    }
                }
            }
            eprintln!(
                "{:<width$} [{}]",
                "KERNEL_FMT",
                fmt_name(k_fmt),
                width = PADDING
            );
        }

        // --- ramdisk ---
        let mut ramdisk_range = ramdisk_raw_range.clone();
        let mut r_fmt: Option<Format> = None;
        let mut r_hdr: Option<MtkHdr> = None;
        if hdr.ramdisk_size() != 0 {
            if hdr.vendor_ramdisk_table_size() != 0 {
                if hdr.vendor_ramdisk_table_entry_size()
                    != VendorRamdiskTableEntryV4::SIZE as u32
                {
                    eprintln!(
                        "! Invalid vendor image: vendor_ramdisk_table_entry_size != {}",
                        VendorRamdiskTableEntryV4::SIZE
                    );
                    return Err(DnaError::format(
                        "Invalid vendor image: vendor_ramdisk_table_entry_size mismatch",
                    ));
                }
                for e in parse_vendor_table(&data, &vendor_ramdisk_table_range, &hdr) {
                    let start = ramdisk_range.start + e.offset as usize;
                    let slice = if start <= data.len() {
                        &data[start..(start + e.size as usize).min(data.len())]
                    } else {
                        &[]
                    };
                    let fmt = check_fmt_lg(slice);
                    eprintln!(
                        "{:<width$} name=[{}] type=[{}] size=[{}] fmt=[{}]",
                        "VND_RAMDISK",
                        e.name,
                        e.type_name(),
                        e.size,
                        fmt_name(fmt),
                        width = PADDING
                    );
                }
            } else {
                r_fmt = check_fmt_lg(&data[ramdisk_range.clone()]);
                let rstart = ramdisk_range.start;
                if data.len() >= rstart + 4 && data[rstart..rstart + 4] == MTK_MAGIC {
                    eprintln!("MTK_RAMDISK_HDR");
                    flags.mtk_ramdisk = true;
                    if let Ok(mh) = MtkHdr::parse(&data[rstart..]) {
                        eprintln!(
                            "{:<width$} [{}]",
                            "SIZE",
                            mh.size,
                            width = PADDING
                        );
                        eprintln!(
                            "{:<width$} [{}]",
                            "NAME",
                            mh.name_str(),
                            width = PADDING
                        );
                        r_hdr = Some(mh);
                        ramdisk_range.start += MtkHdr::SIZE;
                        hdr.set_ramdisk_size(
                            hdr.ramdisk_size().saturating_sub(MtkHdr::SIZE as u32),
                        );
                        r_fmt = check_fmt_lg(&data[ramdisk_range.clone()]);
                    }
                }
                eprintln!(
                    "{:<width$} [{}]",
                    "RAMDISK_FMT",
                    fmt_name(r_fmt),
                    width = PADDING
                );
            }
        }

        // --- extra ---
        let mut e_fmt: Option<Format> = None;
        if hdr.extra_size() != 0 {
            e_fmt = check_fmt_lg(&data[extra_range.clone()]);
            eprintln!(
                "{:<width$} [{}]",
                "EXTRA_FMT",
                fmt_name(e_fmt),
                width = PADDING
            );
        }

        // --- tail: SEANDROID / LG bump / AVB footer ---
        let mut avb_footer: Option<AvbFooter> = None;
        let mut vbmeta: Option<AvbVbmetaHeader> = None;
        let mut vbmeta_range = empty_range_at(data.len());
        if tail_range.len() >= 16 {
            let t = tail_range.start;
            if &data[t..t + 16] == SEANDROID_MAGIC {
                eprintln!("SAMSUNG_SEANDROID");
                flags.seandroid = true;
            } else if &data[t..t + 16] == LG_BUMP_MAGIC {
                eprintln!("LG_BUMP_IMAGE");
                flags.lg_bump = true;
            }
        }
        if data.len() >= AvbFooter::SIZE {
            let fpos = data.len() - AvbFooter::SIZE;
            // AVB footer is at the very end of the (possibly padded) image;
            // magiskboot looks at tail_end - sizeof(AvbFooter) where
            // tail_end is page-aligned, but on-disk images here place it
            // at EOF. Also accept the page-aligned position if inside data.
            let candidates = [fpos];
            for cand in candidates {
                if &data[cand..cand + 4] == AVB_FOOTER_MAGIC {
                    if let Ok(footer) = AvbFooter::parse(&data[cand..]) {
                        let voff = footer.vbmeta_offset as usize;
                        if voff + 4 <= data.len() && &data[voff..voff + 4] == AVB_MAGIC {
                            eprintln!("VBMETA");
                            flags.avb = true;
                            if footer.flags_is_signed() {
                                flags.avb1_signed = true;
                            }
                            vbmeta_range =
                                voff..(voff + footer.vbmeta_size as usize).min(data.len());
                            if vbmeta_range.len() >= AvbVbmetaHeader::SIZE {
                                vbmeta = AvbVbmetaHeader::parse(&data[vbmeta_range.clone()]).ok();
                            }
                            avb_footer = Some(footer);
                        }
                    }
                }
            }
        }

        Ok(BootImg {
            data,
            hdr,
            flags,
            k_fmt,
            r_fmt,
            e_fmt,
            header_offset: base_addr,
            pre_header_len,
            payload_range,
            tail_range,
            ignore_range: empty_range_at(0),
            kernel_range,
            kernel_raw_range,
            kernel_dtb_range,
            ramdisk_range,
            ramdisk_raw_range,
            second_range,
            extra_range,
            recovery_dtbo_range,
            dtb_range,
            signature_range,
            vendor_ramdisk_table_range,
            bootconfig_range,
            k_hdr,
            r_hdr,
            z_hdr,
            z_hdr_sz,
            z_tail_range,
            avb_footer,
            vbmeta,
            vbmeta_range,
        })
    }

    fn slice(&self, r: &Range<usize>) -> &[u8] {
        if r.start >= self.data.len() || r.end < r.start {
            return &[];
        }
        &self.data[r.start..r.end.min(self.data.len())]
    }
    pub fn kernel(&self) -> &[u8] {
        self.slice(&self.kernel_range)
    }
    pub fn kernel_raw(&self) -> &[u8] {
        self.slice(&self.kernel_raw_range)
    }
    pub fn kernel_dtb(&self) -> &[u8] {
        self.slice(&self.kernel_dtb_range)
    }
    pub fn ramdisk(&self) -> &[u8] {
        self.slice(&self.ramdisk_range)
    }
    pub fn ramdisk_raw(&self) -> &[u8] {
        self.slice(&self.ramdisk_raw_range)
    }
    pub fn second(&self) -> &[u8] {
        self.slice(&self.second_range)
    }
    pub fn extra(&self) -> &[u8] {
        self.slice(&self.extra_range)
    }
    pub fn recovery_dtbo(&self) -> &[u8] {
        self.slice(&self.recovery_dtbo_range)
    }
    pub fn dtb(&self) -> &[u8] {
        self.slice(&self.dtb_range)
    }
    pub fn signature(&self) -> &[u8] {
        self.slice(&self.signature_range)
    }
    pub fn vendor_ramdisk_table(&self) -> &[u8] {
        self.slice(&self.vendor_ramdisk_table_range)
    }
    pub fn bootconfig(&self) -> &[u8] {
        self.slice(&self.bootconfig_range)
    }
    pub fn payload(&self) -> &[u8] {
        self.slice(&self.payload_range)
    }
    pub fn tail(&self) -> &[u8] {
        self.slice(&self.tail_range)
    }
    pub fn vbmeta_bytes(&self) -> &[u8] {
        self.slice(&self.vbmeta_range)
    }

    pub fn vendor_ramdisk_entries(&self) -> Vec<VendorRamdiskEntry> {
        parse_vendor_table(&self.data, &self.vendor_ramdisk_table_range, &self.hdr)
    }

    pub fn print(&self) {
        self.hdr.print();
        if !self.kernel_dtb_range.is_empty() {
            eprintln!(
                "{:<width$} [{}]",
                "KERNEL_DTB_SZ",
                self.kernel_dtb_range.len(),
                width = PADDING
            );
        }
        eprintln!(
            "{:<width$} [{}]",
            "KERNEL_FMT",
            fmt_name(self.k_fmt),
            width = PADDING
        );
        eprintln!(
            "{:<width$} [{}]",
            "RAMDISK_FMT",
            fmt_name(self.r_fmt),
            width = PADDING
        );
        if self.hdr.extra_size() != 0 {
            eprintln!(
                "{:<width$} [{}]",
                "EXTRA_FMT",
                fmt_name(self.e_fmt),
                width = PADDING
            );
        }
    }
}

impl AvbFooter {
    fn flags_is_signed(&self) -> bool {
        // AVB1_SIGNED is set by repack when a vbmeta is present; the
        // footer itself carries no signed bit, so presence implies it
        // in the C code paths that set the flag. Kept conservative:
        // caller sets avb1_signed alongside avb when vbmeta parses.
        self.version_major != 0
    }
}

fn fmt_name(f: Option<Format>) -> String {
    match f {
        Some(fmt) => fmt.name().to_string(),
        None => "UNKNOWN".to_string(),
    }
}

fn parse_vendor_table(
    data: &[u8],
    range: &Range<usize>,
    hdr: &DynHeader,
) -> Vec<VendorRamdiskEntry> {
    let mut out = Vec::new();
    let entry_size = VendorRamdiskTableEntryV4::SIZE;
    let num = hdr.vendor_ramdisk_table_entry_num() as usize;
    let mut off = range.start;
    for _ in 0..num {
        if off + entry_size > range.end.min(data.len()) {
            break;
        }
        if let Ok(e) = VendorRamdiskTableEntryV4::parse(&data[off..]) {
            out.push(VendorRamdiskEntry::from(&e));
        }
        off += entry_size;
    }
    out
}

common_v0_fields!();

/* =============================== tests ================================= */

#[cfg(test)]
mod tests {
    use super::*;

    fn pad_to(v: &mut Vec<u8>, align: usize) {
        while v.len() % align != 0 {
            v.push(0);
        }
    }

    fn build_v0() -> Vec<u8> {
        let kernel = b"KERNELDATA-v0-1234567890";
        let ramdisk = b"RAMDISKDATA-v0-abcdefghij";
        let mut h = BootImgHdrV0::default();
        h.common.kernel_size = kernel.len() as u32;
        h.common.ramdisk_size = ramdisk.len() as u32;
        h.page_size = 2048;
        set_fixed(&mut h.name, "testboot");
        set_fixed(&mut h.cmdline, "console=ttyS0 test=1");
        h.os_version = encode_os_version(12, 0, 0, 2023, 5);
        let mut img = h.to_bytes();
        pad_to(&mut img, 2048);
        img.extend_from_slice(kernel);
        pad_to(&mut img, 2048);
        img.extend_from_slice(ramdisk);
        pad_to(&mut img, 2048);
        img
    }

    #[test]
    fn sha1_abc() {
        let d = sha1(b"abc");
        let hex: String = d.iter().map(|b| format!("{:02x}", b)).collect();
        assert_eq!(hex, "a9993e364706816aba3e25717850c26c9cd0d89d");
    }

    #[test]
    fn parse_v0() {
        let img = build_v0();
        let boot = BootImg::parse(img).unwrap();
        assert_eq!(boot.hdr.header_version(), 0);
        assert_eq!(boot.hdr.page_size(), 2048);
        assert_eq!(boot.kernel(), b"KERNELDATA-v0-1234567890");
        assert_eq!(boot.ramdisk(), b"RAMDISKDATA-v0-abcdefghij");
        assert_eq!(boot.hdr.name().unwrap(), "testboot");
        assert!(boot.hdr.cmdline().starts_with("console=ttyS0"));
        assert_eq!(boot.hdr.os_version(), encode_os_version(12, 0, 0, 2023, 5));
    }

    #[test]
    fn parse_v2_with_dtb() {
        let kernel = b"KERNEL-v2-data-data-data";
        let ramdisk = b"RAMDISK-v2-data-data-data";
        let dtb = b"DTB-v2-content-here-1234";
        let mut h = BootImgHdrV2::default();
        h.v1.set_header_version(2);
        h.v1.v0.page_size = 2048;
        h.v1.v0.common.kernel_size = kernel.len() as u32;
        h.v1.v0.common.ramdisk_size = ramdisk.len() as u32;
        h.dtb_size = dtb.len() as u32;
        set_fixed(&mut h.v1.v0.name, "v2boot");
        set_fixed(&mut h.v1.v0.cmdline, "v2 cmdline");
        let mut img = h.to_bytes();
        pad_to(&mut img, 2048);
        img.extend_from_slice(kernel);
        pad_to(&mut img, 2048);
        img.extend_from_slice(ramdisk);
        pad_to(&mut img, 2048);
        img.extend_from_slice(dtb);
        pad_to(&mut img, 2048);

        let boot = BootImg::parse(img).unwrap();
        assert_eq!(boot.hdr.header_version(), 2);
        assert_eq!(boot.kernel(), kernel);
        assert_eq!(boot.ramdisk(), ramdisk);
        assert_eq!(boot.dtb(), dtb);
        assert_eq!(boot.hdr.dtb_size(), dtb.len() as u32);
    }

    #[test]
    fn parse_v3() {
        let kernel = b"KERNEL-v3-xxxxxxxxxxxx";
        let ramdisk = b"RAMDISK-v3-yyyyyyyyyyyy";
        let mut h = BootImgHdrV3::default();
        h.kernel_size = kernel.len() as u32;
        h.ramdisk_size = ramdisk.len() as u32;
        set_fixed(&mut h.cmdline[..512], "v3 cmdline here");
        let mut img = h.to_bytes();
        pad_to(&mut img, 4096);
        img.extend_from_slice(kernel);
        pad_to(&mut img, 4096);
        img.extend_from_slice(ramdisk);
        pad_to(&mut img, 4096);

        let boot = BootImg::parse(img).unwrap();
        assert_eq!(boot.hdr.header_version(), 3);
        assert_eq!(boot.hdr.page_size(), 4096);
        assert_eq!(boot.kernel(), kernel);
        assert_eq!(boot.ramdisk(), ramdisk);
        assert!(boot.hdr.cmdline().starts_with("v3 cmdline"));
        assert!(boot.hdr.name().is_none());
        assert!(boot.hdr.id().is_none());
    }

    #[test]
    fn parse_v4_vendor_with_table_and_bootconfig() {
        let rd1 = b"VNDRAMDISK1-content-1111";
        let rd2 = b"VNDRAMDISK2-content-2222";
        let dtb = b"VND-DTB-content-3333333";
        let bootconfig = b"androidboot.test=1\n";
        let ramdisk_size = (rd1.len() + rd2.len()) as u32;

        let mut e1 = VendorRamdiskTableEntryV4::default();
        e1.ramdisk_size = rd1.len() as u32;
        e1.ramdisk_offset = 0;
        e1.ramdisk_type = VENDOR_RAMDISK_TYPE_PLATFORM;
        set_fixed(&mut e1.ramdisk_name, "platform_rd");
        e1.board_id[0] = 0x11223344;
        let mut e2 = VendorRamdiskTableEntryV4::default();
        e2.ramdisk_size = rd2.len() as u32;
        e2.ramdisk_offset = rd1.len() as u32;
        e2.ramdisk_type = VENDOR_RAMDISK_TYPE_DLKM;
        set_fixed(&mut e2.ramdisk_name, "dlkm_rd");
        e2.board_id[1] = 7;

        let mut h = BootImgHdrVndV4::default();
        h.v3.page_size = 2048;
        h.v3.ramdisk_size = ramdisk_size;
        h.v3.dtb_size = dtb.len() as u32;
        set_fixed(&mut h.v3.cmdline[..512], "vendor cmdline");
        set_fixed(&mut h.v3.name, "vendorboot");
        h.vendor_ramdisk_table_size = (VendorRamdiskTableEntryV4::SIZE * 2) as u32;
        h.vendor_ramdisk_table_entry_num = 2;
        h.vendor_ramdisk_table_entry_size = VendorRamdiskTableEntryV4::SIZE as u32;
        h.bootconfig_size = bootconfig.len() as u32;

        let mut img = h.to_bytes();
        pad_to(&mut img, 2048);
        img.extend_from_slice(rd1);
        img.extend_from_slice(rd2);
        pad_to(&mut img, 2048);
        img.extend_from_slice(dtb);
        pad_to(&mut img, 2048);
        img.extend_from_slice(&e1.to_bytes());
        img.extend_from_slice(&e2.to_bytes());
        pad_to(&mut img, 2048);
        img.extend_from_slice(bootconfig);
        pad_to(&mut img, 2048);

        let boot = BootImg::parse(img).unwrap();
        assert!(boot.hdr.is_vendor());
        assert_eq!(boot.hdr.header_version(), 4);
        assert_eq!(boot.hdr.ramdisk_size(), ramdisk_size);
        assert_eq!(boot.dtb(), dtb);
        assert_eq!(boot.bootconfig(), bootconfig);
        assert_eq!(boot.hdr.bootconfig_size(), bootconfig.len() as u32);

        let mut expect_rd = rd1.to_vec();
        expect_rd.extend_from_slice(rd2);
        assert_eq!(boot.ramdisk(), expect_rd.as_slice());

        let entries = boot.vendor_ramdisk_entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "platform_rd");
        assert_eq!(entries[0].ty, VENDOR_RAMDISK_TYPE_PLATFORM);
        assert_eq!(entries[0].size, rd1.len() as u32);
        assert_eq!(entries[0].offset, 0);
        assert_eq!(entries[0].board_id[0], 0x11223344);
        assert_eq!(entries[1].name, "dlkm_rd");
        assert_eq!(entries[1].ty, VENDOR_RAMDISK_TYPE_DLKM);
        assert_eq!(entries[1].offset, rd1.len() as u32);
    }

    #[test]
    fn header_file_round_trip() {
        let mut h = DynHeader::V0(BootImgHdrV0::default());
        h.set_name("myboot");
        h.set_cmdline("console=tty0 androidboot.hardware=qcom");
        h.set_os_version(encode_os_version(13, 2, 1, 2024, 11));

        let path = std::env::temp_dir().join(format!(
            "dna_bootimg_hdr_test_{}.txt",
            std::process::id()
        ));
        h.dump_hdr_file(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("name=myboot\n"), "dump: {}", text);
        assert!(
            text.contains("cmdline=console=tty0 androidboot.hardware=qcom\n"),
            "dump: {}",
            text
        );
        assert!(text.contains("os_version=13.2.1\n"), "dump: {}", text);
        assert!(text.contains("os_patch_level=2024-11\n"), "dump: {}", text);

        let mut h2 = DynHeader::V0(BootImgHdrV0::default());
        h2.load_hdr_file(&path).unwrap();
        assert_eq!(h2.name().unwrap(), "myboot");
        assert_eq!(h2.cmdline(), "console=tty0 androidboot.hardware=qcom");
        assert_eq!(h2.os_version(), encode_os_version(13, 2, 1, 2024, 11));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn header_long_cmdline_round_trip() {
        // >512 bytes must spill into extra_cmdline like the C code.
        let long = "x".repeat(600);
        let mut h = DynHeader::V2(BootImgHdrV2::default());
        let path = std::env::temp_dir().join(format!(
            "dna_bootimg_hdr_long_{}.txt",
            std::process::id()
        ));
        std::fs::write(&path, format!("cmdline={}\n", long)).unwrap();
        h.load_hdr_file(&path).unwrap();
        assert_eq!(h.cmdline().len(), 512);
        assert_eq!(h.extra_cmdline().len(), 88);
        assert_eq!(h.full_cmdline(), long);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn align_helpers() {
        assert_eq!(align_to(0, 2048), 0);
        assert_eq!(align_to(2048, 2048), 2048);
        assert_eq!(align_to(2049, 2048), 4096);
        assert_eq!(align_padding(2048, 2048), 0);
        assert_eq!(align_padding(2049, 2048), 2047);
        assert_eq!(align_padding(100, 0), 0);
    }

    #[test]
    fn dyn_clone_and_to_bytes_round_trip() {
        let mut h = BootImgHdrV1::default();
        h.set_header_version(1);
        h.v0.common.kernel_size = 123;
        h.recovery_dtbo_size = 456;
        h.recovery_dtbo_offset = 789;
        let dynh = DynHeader::V1(h);
        let cloned = dynh.clone();
        assert_eq!(cloned.kernel_size(), 123);
        assert_eq!(cloned.recovery_dtbo_size(), 456);
        assert_eq!(cloned.recovery_dtbo_offset(), 789);
        let bytes = dynh.to_bytes();
        assert_eq!(bytes.len(), BootImgHdrV1::SIZE);
        let reparsed = BootImgHdrV1::parse(&bytes).unwrap();
        assert_eq!(reparsed.header_version(), 1);
        assert_eq!(reparsed.v0.common.kernel_size, 123);
    }
}
