//! Per-file EROFS compressor used by the `dna mkerofs -z...` builder.
//!
//! Layout produced here is the simple, kernel-correct `COMPRESSED_FULL`
//! datalayout with `h_clusterbits = 0` (one lcluster == one block):
//!
//! * The input is split into pclusters.  A compressed pcluster's input is a
//!   whole number of lclusters (except that the file tail, i.e. the last
//!   partial block, belongs to the last pcluster's input).
//! * For every position we look for the largest input length `k` (in
//!   lclusters) whose compressed size fits the pcluster budget
//!   `P = max_pcluster_blocks` blocks and which saves at least one block
//!   versus storing `k` blocks plain (`ceil(csize/blksz) < k`).  Compressed
//!   size is (essentially) monotone in `k`, so the largest fitting `k` is
//!   found with a binary search over `k`, reusing cached compressions, and
//!   the final choice is verified explicitly.  If no `k >= 2` works, one
//!   PLAIN lcluster (raw block) is emitted for that block.  This is the
//!   fixed-output ("lz4_0padding" / compress-to-destSize style) packing
//!   used by erofs-utils: each pcluster is filled with as much input as
//!   fits the `P * blksz` output budget (see `-C <bytes>` in mkerofs,
//!   which sets `max_pcluster_blocks = bytes / blksz`; values > 1 set
//!   the BIG_PCLUSTER feature).
//! * A compressed pcluster occupies exactly `ceil(csize/blksz)` blocks
//!   (`<= P`).  With `zero_padding` the compressed bytes are right-aligned
//!   in the pcluster (leading zeros), as EROFS `LZ4_0PADDING` /
//!   `ZERO_PADDING` requires for LZ4 and accepts for the other algorithms.
//! * Indexes: one per lcluster of the file (`ceil(size/blksz)` of them),
//!   exactly as `z_erofs_write_full_indexes` in erofs-utils:
//!   first lcluster of a compressed pcluster is HEAD1 with
//!   `di_clusterofs = 0` and `di_u.blkaddr`; following lclusters are
//!   NONHEAD with `delta[0]` = distance back to the head and `delta[1]` =
//!   distance forward to the next head (or past the end for the last
//!   pcluster).  For big pclusters (more than one block) the first
//!   NONHEAD's `delta[0]` carries `Z_EROFS_LI_D0_CBLKCNT` plus the
//!   compressed block count and the map-header advise gets
//!   `Z_EROFS_ADVISE_BIG_PCLUSTER_1`.  PLAIN lclusters carry type PLAIN,
//!   clusterofs 0 and `blkaddr`.  `blkaddr` fields are relative to the
//!   file's first data block; call [`ZFile::relocate`].
//! * The kernel derives a HEAD pcluster's output length from the distance
//!   to the next HEAD/PLAIN lcluster (or the file size), so every encoded
//!   pcluster decompresses to exactly its input length (`k*blksz`, or the
//!   tail length for the final pcluster).
//!
//! Algorithms: LZ4 uses `lz4_flex::block::compress` (fast LZ4) when no
//! level is given.  `ALG_LZ4HC` (and LZ4 with an explicit level, as
//! produced by `-zlz4hc,<level>` parsing) uses the pure-Rust HC encoder
//! in [`crate::lz4hc`] (hash chains, levels 1-12, default 9), producing
//! a raw LZ4 block decodable by lz4_flex and by the EROFS decompressor;
//! the on-disk algorithm id remains 0 (LZ4).  DEFLATE is raw deflate
//! (no zlib header), ZSTD uses the `zstd` C crate for encoding only (the
//! one allowed C exception), and LZMA is MicroLZMA (raw LZMA1 lc=3 lp=0
//! pb=2, no end marker, first byte replaced by `!props`).

use std::collections::HashMap;
use std::io::Write as _;

use crate::{DnaError, Result};

/// Algorithm ids stored in the map header (`h_algorithmtype` low nibble).
pub const ALG_LZ4: u8 = 0;
pub const ALG_LZMA: u8 = 1;
pub const ALG_DEFLATE: u8 = 2;
pub const ALG_ZSTD: u8 = 3;
/// Internal pseudo-algorithm: LZ4HC. Stored on disk as [`ALG_LZ4`].
pub const ALG_LZ4HC: u8 = 4;

/// Dictionary size stated in the superblock LZMA config by the builder.
pub const LZMA_DICT_SIZE: u32 = 8 << 20;

/// `Z_EROFS_LCLUSTER_TYPE_*` values (low two bits of `di_advise`).
const TYPE_PLAIN: u16 = 0;
const TYPE_HEAD1: u16 = 1;
const TYPE_NONHEAD: u16 = 2;
#[allow(dead_code)]
const TYPE_HEAD2: u16 = 3;

/// `Z_EROFS_ADVISE_BIG_PCLUSTER_1`.
const ADVISE_BIG_PCLUSTER_1: u16 = 0x0002;
/// `Z_EROFS_LI_D0_CBLKCNT`.
const LI_D0_CBLKCNT: u16 = 1 << 11;

/// Maps an internal algorithm id to the on-disk algorithm id.
pub fn disk_alg(alg: u8) -> u8 {
    if alg == ALG_LZ4HC { ALG_LZ4 } else { alg }
}

#[derive(Debug, Clone)]
pub struct ZCompressOpts {
    /// 0 LZ4, 1 LZMA (MicroLZMA), 2 DEFLATE, 3 ZSTD, 4 LZ4HC (disk: LZ4).
    /// For ALG_LZ4, `level: Some(_)` also selects the HC encoder.
    pub alg: u8,
    pub level: Option<i32>,
    pub blkszbits: u32,
    /// Maximum pcluster size in blocks, from `-C`. Must be >= 1.
    pub max_pcluster_blocks: u32,
    /// LZ4_0PADDING feature: right-align compressed data inside its
    /// pcluster (leading zeros). Always true for lz4 in practice.
    pub zero_padding: bool,
}

#[derive(Debug, Clone)]
pub struct ZFile {
    /// Bytes to place at `round_up(inode_end_incl_xattrs, 8)`:
    /// `z_erofs_map_header` (8 bytes) + 8 reserved zero bytes + the full
    /// lcluster indexes (8 bytes each). `blkaddr` fields are relative to
    /// the file's first data block; call [`ZFile::relocate`].
    pub meta: Vec<u8>,
    /// All pcluster blocks of the file, concatenated
    /// (len = nblocks << blkszbits).
    pub data: Vec<u8>,
    /// Number of data blocks (goes into the inode's
    /// `i_u.compressed_blocks`).
    pub nblocks: u32,
    /// Whether any pcluster spans more than one block (the superblock
    /// BIG_PCLUSTER feature is then needed).
    pub big_pcluster: bool,
}

impl ZFile {
    /// Adds `base_blkaddr` to every HEAD/PLAIN `di_u.blkaddr` in `meta`.
    pub fn relocate(&mut self, base_blkaddr: u32) {
        // meta = 8-byte map header + 8 reserved bytes, then indexes.
        let mut off = 16usize;
        while off + 8 <= self.meta.len() {
            let advise = u16::from_le_bytes([self.meta[off], self.meta[off + 1]]);
            let ty = advise & 0x3;
            if ty != TYPE_NONHEAD {
                let cur = u32::from_le_bytes([
                    self.meta[off + 4],
                    self.meta[off + 5],
                    self.meta[off + 6],
                    self.meta[off + 7],
                ]);
                let relocated = cur.wrapping_add(base_blkaddr);
                self.meta[off + 4..off + 8].copy_from_slice(&relocated.to_le_bytes());
            }
            off += 8;
        }
    }
}

/// One emitted extent, before index/data serialisation.
struct Extent {
    /// Input length in lclusters (a tail partial block counts as one).
    input_lclusters: u32,
    /// Blocks occupied in the output (1 for PLAIN).
    pblocks: u32,
    plain: bool,
    /// Padded output bytes, exactly `pblocks << blkszbits` long.
    bytes: Vec<u8>,
}

#[allow(dead_code)]
fn round_up(v: usize, align: usize) -> usize {
    (v + align - 1) & !(align - 1)
}

/// Raw LZMA1 (lc=3, lp=0, pb=2, no end marker) with the first byte
/// replaced by `!props` (MicroLZMA, as erofs-utils/kernel expect).
pub fn microlzma_encode(input: &[u8], level: u32, dict_size: u32) -> Result<Vec<u8>> {
    use lzma_rust2::{LzmaOptions, LzmaWriter};

    if dict_size == 0 {
        return Err(DnaError::invalid("lzma dict_size must be > 0"));
    }
    let _ = level; // preset choice does not affect the format; dict/lc/lp/pb do.
    let mut opts = LzmaOptions::default();
    opts.dict_size = dict_size;
    opts.lc = 3;
    opts.lp = 0;
    opts.pb = 2;
    let mut writer = LzmaWriter::new_no_header(Vec::new(), &opts, false)
        .map_err(|e| DnaError::other(format!("microlzma init: {e}")))?;
    writer
        .write_all(input)
        .map_err(|e| DnaError::other(format!("microlzma encode: {e}")))?;
    let mut out = writer
        .finish()
        .map_err(|e| DnaError::other(format!("microlzma finish: {e}")))?;
    if out.is_empty() {
        return Err(DnaError::other("microlzma produced no output"));
    }
    // props = (pb * 5 + lp) * 9 + lc = (2*5 + 0)*9 + 3 = 93.
    let props: u8 = ((2 * 5 + 0) * 9 + 3) as u8;
    out[0] = !props;
    Ok(out)
}

fn compress_alg(alg: u8, input: &[u8], level: Option<i32>) -> Result<Vec<u8>> {
    match alg {
        ALG_LZ4HC => {
            // Real LZ4HC (hash chains), level 1-12, default 9.
            let lvl = level.unwrap_or(9);
            Ok(crate::lz4hc::compress(input, lvl))
        }
        ALG_LZ4 => {
            // Raw LZ4 block, no size prefix. An explicit level (as
            // parsed from `-zlz4hc,<level>`, which maps to alg LZ4)
            // selects the HC encoder; no level means fast LZ4.
            match level {
                Some(lvl) => Ok(crate::lz4hc::compress(input, lvl)),
                None => Ok(lz4_flex::block::compress(input)),
            }
        }
        ALG_LZMA => {
            let lvl = level.unwrap_or(6).clamp(0, 9) as u32;
            microlzma_encode(input, lvl, LZMA_DICT_SIZE)
        }
        ALG_DEFLATE => {
            let lvl = level.unwrap_or(9).clamp(0, 9);
            use std::io::Write;
            let mut enc = flate2::write::DeflateEncoder::new(
                Vec::with_capacity(input.len() / 2 + 64),
                flate2::Compression::new(lvl as u32),
            );
            enc.write_all(input)
                .map_err(|e| DnaError::other(format!("deflate: {e}")))?;
            let out = enc
                .finish()
                .map_err(|e| DnaError::other(format!("deflate: {e}")))?;
            Ok(out)
        }
        ALG_ZSTD => {
            let lvl = level.unwrap_or(3);
            zstd::bulk::compress(input, lvl)
                .map_err(|e| DnaError::other(format!("zstd compress: {e}")))
        }
        other => Err(DnaError::invalid(format!(
            "unknown compression algorithm {other}"
        ))),
    }
}

/// Compresses one file. Returns `None` when the file is smaller than one
/// block or when compression would not save at least one block overall
/// (the caller then stores it uncompressed).
pub fn compress_file(data: &[u8], o: &ZCompressOpts) -> Result<Option<ZFile>> {
    if !(9..=16).contains(&o.blkszbits) {
        return Err(DnaError::invalid(format!(
            "invalid blkszbits {}",
            o.blkszbits
        )));
    }
    if o.max_pcluster_blocks == 0 {
        return Err(DnaError::invalid("max_pcluster_blocks must be >= 1"));
    }
    if o.alg > ALG_LZ4HC {
        return Err(DnaError::invalid(format!(
            "unknown compression algorithm {}",
            o.alg
        )));
    }
    let blksz = 1usize << o.blkszbits;
    if data.len() < blksz {
        return Ok(None);
    }
    let n_lclusters = ((data.len() + blksz - 1) / blksz) as u32;
    let budget = o.max_pcluster_blocks as usize;
    let budget_bytes = budget.saturating_mul(blksz);

    let mut extents: Vec<Extent> = Vec::new();
    let mut pos_lc: u32 = 0;

    while pos_lc < n_lclusters {
        let remaining = n_lclusters - pos_lc;
        let start = pos_lc as usize * blksz;

        // Cache compressions per k for this position; compressed size is
        // monotone enough in k for a binary search on "fits the budget".
        let mut cache: HashMap<u32, Vec<u8>> = HashMap::new();
        let get_comp = |cache: &mut HashMap<u32, Vec<u8>>, k: u32| -> Result<Vec<u8>> {
            if let Some(v) = cache.get(&k) {
                return Ok(v.clone());
            }
            let end = ((pos_lc + k) as usize * blksz).min(data.len());
            let comp = compress_alg(o.alg, &data[start..end], o.level)?;
            cache.insert(k, comp.clone());
            Ok(comp)
        };

        // Largest k in 1..=remaining whose compressed size fits the budget.
        let mut best_fit: Option<u32> = None;
        let (mut lo, mut hi) = (1u32, remaining);
        while lo <= hi {
            let mid = lo + (hi - lo) / 2;
            let comp = get_comp(&mut cache, mid)?;
            if comp.len() <= budget_bytes {
                best_fit = Some(mid);
                lo = mid.saturating_add(1);
            } else if mid == 0 {
                break;
            } else {
                hi = mid - 1;
            }
        }

        // Verify the final choice: it must fit *and* save >= 1 block.
        // If the largest fitting k does not save (e.g. a compressible
        // prefix followed by random data inflates a big pcluster), walk
        // down looking for a smaller saving k.
        let mut chosen: Option<(u32, Vec<u8>, u32)> = None;
        if let Some(mut k) = best_fit {
            loop {
                if k < 2 {
                    break;
                }
                let comp = get_comp(&mut cache, k)?;
                let pblocks = ((comp.len() + blksz - 1) / blksz) as u32;
                if comp.len() <= budget_bytes && pblocks < k {
                    chosen = Some((k, comp, pblocks));
                    break;
                }
                k -= 1;
            }
        }

        if let Some((k, comp, pblocks)) = chosen {
            let total = pblocks as usize * blksz;
            let mut bytes = vec![0u8; total];
            if o.zero_padding {
                // Right-align: leading zeros, compressed data at the end.
                let off = total - comp.len();
                bytes[off..].copy_from_slice(&comp);
            } else {
                bytes[..comp.len()].copy_from_slice(&comp);
            }
            extents.push(Extent {
                input_lclusters: k,
                pblocks,
                plain: false,
                bytes,
            });
            pos_lc += k;
        } else {
            // One PLAIN lcluster: raw block, zero padded to a full block.
            let end = start.saturating_add(blksz).min(data.len());
            let mut bytes = vec![0u8; blksz];
            bytes[..end - start].copy_from_slice(&data[start..end]);
            extents.push(Extent {
                input_lclusters: 1,
                pblocks: 1,
                plain: true,
                bytes,
            });
            pos_lc += 1;
        }
    }

    let nblocks: u32 = extents.iter().map(|e| e.pblocks).sum();
    if nblocks >= n_lclusters {
        // Compression would not save at least one block overall.
        return Ok(None);
    }
    let big_pcluster = extents.iter().any(|e| !e.plain && e.pblocks > 1);

    // Serialise data blocks and indexes.
    let mut out_data: Vec<u8> = Vec::with_capacity(nblocks as usize * blksz);
    let mut indexes: Vec<[u8; 8]> = Vec::with_capacity(n_lclusters as usize);
    let mut rel_blk: u32 = 0;
    for e in &extents {
        if e.plain {
            let mut di = [0u8; 8];
            di[0..2].copy_from_slice(&TYPE_PLAIN.to_le_bytes()); // di_advise
            di[2..4].copy_from_slice(&0u16.to_le_bytes()); // di_clusterofs
            di[4..8].copy_from_slice(&rel_blk.to_le_bytes()); // di_u.blkaddr
            indexes.push(di);
        } else {
            let k = e.input_lclusters;
            // HEAD1.
            let mut di = [0u8; 8];
            di[0..2].copy_from_slice(&TYPE_HEAD1.to_le_bytes());
            di[2..4].copy_from_slice(&0u16.to_le_bytes());
            di[4..8].copy_from_slice(&rel_blk.to_le_bytes());
            indexes.push(di);
            // NONHEAD lclusters.
            for j in 1..k {
                let mut di = [0u8; 8];
                di[0..2].copy_from_slice(&TYPE_NONHEAD.to_le_bytes());
                di[2..4].copy_from_slice(&0u16.to_le_bytes()); // clusterofs
                let delta0: u16 = if j == 1 && big_pcluster && e.pblocks > 1 {
                    LI_D0_CBLKCNT | (e.pblocks as u16)
                } else if j >= LI_D0_CBLKCNT as u32 {
                    // Avoid aliasing the CBLKCNT flag (see erofs-utils).
                    LI_D0_CBLKCNT - 1
                } else {
                    j as u16
                };
                let delta1: u16 = (k - j) as u16;
                di[4..6].copy_from_slice(&delta0.to_le_bytes());
                di[6..8].copy_from_slice(&delta1.to_le_bytes());
                indexes.push(di);
            }
        }
        out_data.extend_from_slice(&e.bytes);
        rel_blk += e.pblocks;
    }
    debug_assert_eq!(indexes.len() as u32, n_lclusters);
    debug_assert_eq!(out_data.len(), nblocks as usize * blksz);

    // Map header: h_fragmentoff=0, h_advise, h_algorithmtype, h_clusterbits=0,
    // then 8 reserved zero bytes.
    let advise: u16 = if big_pcluster { ADVISE_BIG_PCLUSTER_1 } else { 0 };
    let mut meta = vec![0u8; 16];
    meta[0..4].copy_from_slice(&0u32.to_le_bytes()); // h_fragmentoff
    meta[4..6].copy_from_slice(&advise.to_le_bytes()); // h_advise
    meta[6] = disk_alg(o.alg) & 0xf; // h_algorithmtype (head1 alg in low nibble)
    meta[7] = 0; // h_clusterbits = 0 (lcluster size == block size)
    // meta[8..16] reserved zero bytes.
    for di in &indexes {
        meta.extend_from_slice(di);
    }

    Ok(Some(ZFile {
        meta,
        data: out_data,
        nblocks,
        big_pcluster,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::erofs::{decompress, zmap};

    const BLKSZBITS: u32 = 12;
    const BLKSZ: usize = 1 << BLKSZBITS;

    struct MemReader(Vec<u8>);

    impl zmap::ReadAt for MemReader {
        fn read_at(&self, offset: u64, len: usize) -> Result<Vec<u8>> {
            let start = offset as usize;
            if start >= self.0.len() {
                return Ok(Vec::new());
            }
            let end = (start + len).min(self.0.len());
            Ok(self.0[start..end].to_vec())
        }
    }

    fn xorshift(state: &mut u64) -> u64 {
        let mut x = *state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *state = x;
        x
    }

    fn random_bytes(n: usize, seed: u64) -> Vec<u8> {
        let mut s = seed | 1;
        let mut v = Vec::with_capacity(n);
        while v.len() < n {
            v.extend_from_slice(&xorshift(&mut s).to_le_bytes());
        }
        v.truncate(n);
        v
    }

    fn test_data() -> Vec<u8> {
        // 300 KiB compressible, then 64 KiB random, then a 9000-byte tail.
        let mut v: Vec<u8> = (0..300 * 1024u32).map(|i| ((i * 7 + i / 251) & 0xff) as u8).collect();
        v.extend_from_slice(&random_bytes(64 * 1024, 0x1234_5678_9abc_def0));
        v.extend((0..9000u32).map(|i| ((i * 13 + 5) & 0xff) as u8));
        v
    }

    fn roundtrip(alg: u8, max_pcluster_blocks: u32, original: &[u8]) {
        roundtrip_level(alg, None, max_pcluster_blocks, original)
    }

    fn roundtrip_level(alg: u8, level: Option<i32>, max_pcluster_blocks: u32, original: &[u8]) {
        let dalg = disk_alg(alg);
        let opts = ZCompressOpts {
            alg,
            level,
            blkszbits: BLKSZBITS,
            max_pcluster_blocks,
            zero_padding: true,
        };
        let mut zf = compress_file(original, &opts)
            .unwrap()
            .unwrap_or_else(|| panic!("alg {alg} maxp {max_pcluster_blocks}: expected Some"));
        assert!(zf.data.len() as u64 == (zf.nblocks as u64) << BLKSZBITS);
        zf.relocate(1);

        // Image: [fake 64-byte extended inode at 0][meta at 64] ... data at block 1.
        let mut img = vec![0u8; BLKSZ];
        img[64..64 + zf.meta.len()].copy_from_slice(&zf.meta);
        img.extend_from_slice(&zf.data);
        let reader = MemReader(img);

        let mut sb_feature_incompat: u32 = 0x1; // ZERO_PADDING
        if zf.big_pcluster {
            sb_feature_incompat |= 0x2;
        }
        let inode = zmap::ZInode {
            nid: 1,
            inode_pos: 0,
            inode_isize: 64,
            xattr_isize: 0,
            datalayout: 1, // COMPRESSED_FULL
            size: original.len() as u64,
            blkszbits: BLKSZBITS,
            sb_feature_incompat,
            sb_packed_nid: 0,
            ..Default::default()
        };
        let info = zmap::load_info(&reader, &inode).unwrap();

        let mut decoded: Vec<u8> = Vec::with_capacity(original.len());
        let mut la: u64 = 0;
        while la < original.len() as u64 {
            let m = zmap::map_blocks_full(&reader, &inode, &info, la).unwrap();
            assert_eq!(m.m_la, la, "alg {alg} maxp {max_pcluster_blocks} la {la}");
            assert!(m.m_llen > 0, "alg {alg} maxp {max_pcluster_blocks} empty mapping at la {la}");
            let pa = m.m_pa as usize;
            let plen = m.m_plen as usize;
            let raw = &reader.0[pa..pa + plen];
            if !m.encoded
                || m.m_algorithmformat == zmap::Z_EROFS_COMPRESSION_SHIFTED
                || m.m_algorithmformat == zmap::Z_EROFS_COMPRESSION_INTERLACED
            {
                let remaining = original.len() as u64 - la;
                let take = (m.m_llen as u64).min(remaining) as usize;
                decoded.extend_from_slice(&raw[..take]);
            } else {
                // Strip leading zero padding.
                let mut inp = raw;
                while inp.len() > 1 && inp[0] == 0 {
                    inp = &inp[1..];
                }
                let out = decompress::decompress_with_dict(
                    dalg,
                    inp,
                    m.m_llen as usize,
                    false,
                    LZMA_DICT_SIZE as usize,
                )
                .unwrap();
                assert_eq!(out.len() as u64, m.m_llen, "alg {alg} la {la}");
                decoded.extend_from_slice(&out);
            }
            la = m.m_la + m.m_llen;
        }
        assert_eq!(decoded.len(), original.len(), "alg {alg} maxp {max_pcluster_blocks}");
        assert_eq!(decoded.as_slice(), original, "alg {alg} maxp {max_pcluster_blocks}");
    }

    #[test]
    fn roundtrip_all_algs() {
        let data = test_data();
        for alg in [ALG_LZ4, ALG_LZMA, ALG_DEFLATE, ALG_ZSTD, ALG_LZ4HC] {
            for maxp in [1u32, 4u32, 16u32] {
                roundtrip(alg, maxp, &data);
            }
        }
        // LZ4 with an explicit level selects HC on disk as plain LZ4.
        for maxp in [1u32, 16u32] {
            roundtrip_level(ALG_LZ4, Some(9), maxp, &data);
            roundtrip_level(ALG_LZ4HC, Some(12), maxp, &data);
        }
    }

    #[test]
    fn lz4hc_smaller_than_fast_lz4() {
        // Compressible data where hash-chain search beats single-candidate.
        let s: Vec<u8> = (0..200u32).map(|i| ((i * 37 + 11) & 0xff) as u8).collect();
        let mut data: Vec<u8> = Vec::new();
        data.extend_from_slice(&s);
        for round in 0..100u32 {
            for d in 0..8u32 {
                data.extend_from_slice(&s[0..4]);
                data.push(0xffu8.wrapping_sub(d as u8));
                data.extend_from_slice(&random_bytes(20, 0x1234 ^ ((round * 8 + d) as u64).wrapping_mul(0x2545_f491)));
            }
            data.extend_from_slice(&s);
            data.extend_from_slice(&round.to_le_bytes());
            data.extend_from_slice(&[0xabu8; 12]);
        }
        let mk = |alg: u8, level: Option<i32>| ZCompressOpts {
            alg,
            level,
            blkszbits: BLKSZBITS,
            max_pcluster_blocks: 16,
            zero_padding: true,
        };
        let fast = compress_file(&data, &mk(ALG_LZ4, None)).unwrap().unwrap();
        let hc = compress_file(&data, &mk(ALG_LZ4HC, Some(9))).unwrap().unwrap();
        assert!(
            hc.nblocks < fast.nblocks || hc.data.len() < fast.data.len(),
            "HC nblocks {} must beat fast nblocks {}",
            hc.nblocks,
            fast.nblocks
        );
        assert!(hc.big_pcluster, "16-block budget with compressible data should use big pclusters");
        // And the HC output must roundtrip through the EROFS decompressor.
        roundtrip(ALG_LZ4HC, 16, &data);
    }

    #[test]
    fn none_for_random_and_small() {
        let random = random_bytes(64 * 1024, 0xdead_beef_cafe_f00d);
        for alg in [ALG_LZ4, ALG_LZMA, ALG_DEFLATE, ALG_ZSTD, ALG_LZ4HC] {
            for maxp in [1u32, 4u32] {
                let opts = ZCompressOpts {
                    alg,
                    level: None,
                    blkszbits: BLKSZBITS,
                    max_pcluster_blocks: maxp,
                    zero_padding: true,
                };
                assert!(
                    compress_file(&random, &opts).unwrap().is_none(),
                    "alg {alg} maxp {maxp} random must be None"
                );
                assert!(
                    compress_file(&random[..100], &opts).unwrap().is_none(),
                    "alg {alg} maxp {maxp} <1 block must be None"
                );
                assert!(
                    compress_file(&[], &opts).unwrap().is_none(),
                    "alg {alg} maxp {maxp} empty must be None"
                );
            }
        }
    }

    #[test]
    fn microlzma_roundtrip() {
        let input = test_data();
        let enc = microlzma_encode(&input[..8192], 6, LZMA_DICT_SIZE).unwrap();
        assert_eq!(enc[0], !93u8); // !props for lc=3 lp=0 pb=2
        let dec = decompress::decompress_with_dict(
            ALG_LZMA,
            &enc,
            8192,
            false,
            LZMA_DICT_SIZE as usize,
        )
        .unwrap();
        assert_eq!(dec.as_slice(), &input[..8192]);
    }

    #[test]
    fn relocate_only_touches_head_and_plain() {
        let mut zf = ZFile {
            meta: vec![0u8; 16 + 8 * 3],
            data: Vec::new(),
            nblocks: 0,
            big_pcluster: false,
        };
        // idx0 HEAD blkaddr=5, idx1 NONHEAD deltas=(1,1), idx2 PLAIN blkaddr=7
        zf.meta[16..16 + 2].copy_from_slice(&TYPE_HEAD1.to_le_bytes());
        zf.meta[16 + 4..16 + 8].copy_from_slice(&5u32.to_le_bytes());
        zf.meta[24..24 + 2].copy_from_slice(&TYPE_NONHEAD.to_le_bytes());
        zf.meta[24 + 4..24 + 6].copy_from_slice(&1u16.to_le_bytes());
        zf.meta[24 + 6..24 + 8].copy_from_slice(&1u16.to_le_bytes());
        zf.meta[32..32 + 2].copy_from_slice(&TYPE_PLAIN.to_le_bytes());
        zf.meta[32 + 4..32 + 8].copy_from_slice(&7u32.to_le_bytes());
        zf.relocate(100);
        let get = |off: usize| {
            u32::from_le_bytes([
                zf.meta[off + 4],
                zf.meta[off + 5],
                zf.meta[off + 6],
                zf.meta[off + 7],
            ])
        };
        assert_eq!(get(16), 105);
        assert_eq!(u16::from_le_bytes([zf.meta[24 + 4], zf.meta[24 + 5]]), 1);
        assert_eq!(u16::from_le_bytes([zf.meta[24 + 6], zf.meta[24 + 7]]), 1);
        assert_eq!(get(32), 107);
    }

    #[test]
    fn meta_layout_sanity() {
        let data = test_data();
        let opts = ZCompressOpts {
            alg: ALG_LZ4,
            level: None,
            blkszbits: BLKSZBITS,
            max_pcluster_blocks: 1,
            zero_padding: true,
        };
        let zf = compress_file(&data, &opts).unwrap().unwrap();
        // header + 8 reserved + one index per lcluster
        let nlc = round_up(data.len(), BLKSZ) / BLKSZ;
        assert_eq!(zf.meta.len(), 16 + nlc * 8);
        assert_eq!(zf.meta[6], ALG_LZ4);
        assert_eq!(zf.meta[7], 0);
        assert!(zf.meta[8..16].iter().all(|&b| b == 0));
        assert!(!zf.big_pcluster); // max_pcluster_blocks = 1
    }
}
