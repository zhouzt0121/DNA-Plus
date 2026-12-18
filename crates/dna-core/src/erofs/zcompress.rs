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
//!   versus storing `k` blocks plain (`ceil(csize/blksz) < k`).  If no
//!   `k >= 2` works, PLAIN lclusters (raw blocks) are emitted.  This is
//!   the fixed-output ("lz4_0padding" / compress-to-destSize style)
//!   packing used by erofs-utils: each pcluster is filled with as much
//!   input as fits the `P * blksz` output budget (see `-C <bytes>` in
//!   mkerofs, which sets `max_pcluster_blocks = bytes / blksz`; values
//!   > 1 set the BIG_PCLUSTER feature).
//! * Segments (erofs-check-cli): the file is split into independent
//!   lcluster-aligned segments of `SEGMENT_BYTES` input.  Every pcluster
//!   stays inside one segment, each segment is compressed by a pure
//!   function of its own bytes, and the extents are assembled in order,
//!   so [`compress_file`] (serial) and [`compress_file_parallel`]
//!   (segments on worker threads) produce byte-identical images.  A
//!   segment boundary can only force one extra pcluster break, which
//!   costs at most one pcluster's worth of ratio per 4 MiB.
//! * Speed (mkerofs-speed / erofs-check-cli): LZ4HC uses a true
//!   single-pass compress-to-destSize (`crate::lz4hc::compress_dest_size_cached`,
//!   per-thread reused encoder state).  One pass over the remaining
//!   input finds how much fits the budget; the lcluster count of the
//!   result is then verified with at most two exact-length passes
//!   (`k_max` and the smallest k the linear estimate says can save).
//!   The old code decremented k one lcluster at a time and recompressed
//!   every time, and on incompressible input (APKs, already-deflated
//!   data) that meant ~20 full 60 KiB compressions per 4 KiB lcluster
//!   before it finally stored the block plain.
//! * Incompressible windows: a fast LZ4 probe over the next budget-sized
//!   window decides whether any compression is possible at all.  When it
//!   cannot shrink the window, `P` plain lclusters are emitted in bulk
//!   with no HC work, which is what makes a vendor tree of already
//!   compressed files fast (fast LZ4 speed instead of HC speed).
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

use std::io::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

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

/// Input bytes per independent compression segment. Segments are
/// compressed on their own and assembled in order, so the serial and
/// the parallel path produce identical bytes. Depends only on the
/// block size (never on the thread count).
const SEGMENT_BYTES: usize = 4 << 20;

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
    input_lclusters: u32,
    pblocks: u32,
    plain: bool,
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
    let _ = level;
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
    let props: u8 = ((2 * 5 + 0) * 9 + 3) as u8;
    out[0] = !props;
    Ok(out)
}

fn compress_alg(alg: u8, input: &[u8], level: Option<i32>) -> Result<Vec<u8>> {
    match alg {
        ALG_LZ4HC => {
            let lvl = level.unwrap_or(9);
            Ok(crate::lz4hc::compress(input, lvl))
        }
        ALG_LZ4 => match level {
            Some(lvl) => Ok(crate::lz4hc::compress(input, lvl)),
            None => Ok(lz4_flex::block::compress(input)),
        },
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

/// HC level if this algorithm/level combo selects the HC encoder.
fn hc_level(alg: u8, level: Option<i32>) -> Option<i32> {
    match alg {
        ALG_LZ4HC => Some(level.unwrap_or(9)),
        ALG_LZ4 => level,
        _ => None,
    }
}

#[inline]
fn ceil_blocks(len: usize, blksz: usize) -> u32 {
    ((len + blksz - 1) / blksz) as u32
}

fn push_plain(extents: &mut Vec<Extent>, data: &[u8], start: usize, blksz: usize) {
    let end = start.saturating_add(blksz).min(data.len());
    let mut bytes = vec![0u8; blksz];
    if start < end {
        bytes[..end - start].copy_from_slice(&data[start..end]);
    }
    extents.push(Extent {
        input_lclusters: 1,
        pblocks: 1,
        plain: true,
        bytes,
    });
}

/// Emits `k` plain lclusters starting at `start` in one step.
fn push_plain_run(extents: &mut Vec<Extent>, data: &[u8], start: usize, k: u32, blksz: usize) {
    for i in 0..k {
        push_plain(extents, data, start + i as usize * blksz, blksz);
    }
}

fn push_compressed(
    extents: &mut Vec<Extent>,
    comp: &[u8],
    k: u32,
    pblocks: u32,
    blksz: usize,
    zero_padding: bool,
) {
    let total = pblocks as usize * blksz;
    let mut bytes = vec![0u8; total];
    if zero_padding {
        let off = total - comp.len();
        bytes[off..].copy_from_slice(comp);
    } else {
        bytes[..comp.len()].copy_from_slice(comp);
    }
    extents.push(Extent {
        input_lclusters: k,
        pblocks,
        plain: false,
        bytes,
    });
}

/// Generic (non-destSize) search for the largest saving k at a
/// position: exponential probing (1, 2, 4, ...) until the output
/// exceeds the budget, then binary search in the bracket. Probe
/// sizes are bounded by the first non-fitting probe, so no
/// multi-megabyte prefix is ever compressed merely to fill one
/// pcluster. Returns `(k, compressed, pblocks)`.
fn find_generic(
    data: &[u8],
    start: usize,
    pos_lc: u32,
    remaining_lc: u32,
    blksz: usize,
    budget_bytes: usize,
    alg: u8,
    level: Option<i32>,
) -> Result<Option<(u32, Vec<u8>, u32)>> {
    if remaining_lc < 2 {
        return Ok(None);
    }
    let get = |k: u32| -> Result<Vec<u8>> {
        let end = ((pos_lc + k) as usize * blksz).min(data.len());
        compress_alg(alg, &data[start..end], level)
    };

    let mut best: Option<(u32, Vec<u8>)> = None;
    let mut hi: u32 = remaining_lc;
    let mut probe: u32 = 1;
    loop {
        if probe > remaining_lc {
            break;
        }
        let comp = get(probe)?;
        if comp.len() <= budget_bytes {
            let reached_end = probe == remaining_lc;
            best = Some((probe, comp));
            if reached_end {
                break;
            }
            probe = probe.saturating_mul(2);
        } else {
            hi = probe - 1;
            break;
        }
    }
    let (mut k, mut comp) = match best {
        Some(v) if v.0 >= 2 => v,
        _ => return Ok(None),
    };
    // Binary search (k, hi] for the largest fitting length.
    let mut lo = k + 1;
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let c = get(mid)?;
        if c.len() <= budget_bytes {
            k = mid;
            comp = c;
            lo = mid.saturating_add(1);
        } else if mid == 0 {
            break;
        } else {
            hi = mid - 1;
        }
    }
    // Verify saving; walk down in the rare non-saving case.
    loop {
        if k < 2 {
            return Ok(None);
        }
        let pblocks = ceil_blocks(comp.len(), blksz);
        if comp.len() <= budget_bytes && pblocks < k {
            return Ok(Some((k, comp, pblocks)));
        }
        k -= 1;
        if k < 2 {
            return Ok(None);
        }
        comp = get(k)?;
    }
}

/// Cheap incompressibility probe: fast LZ4 over the next budget-sized
/// window. If even fast LZ4 cannot shrink it, the window is stored as
/// plain lclusters in bulk (no HC work at all).
fn incompressible_window(rest: &[u8], budget_bytes: usize) -> bool {
    let probe_len = rest.len().min(budget_bytes);
    if probe_len == 0 {
        return false;
    }
    let out = lz4_flex::block::compress(&rest[..probe_len]);
    out.len() >= probe_len
}

/// Compresses one independent segment. `seg` is either a whole number of
/// lclusters (interior segment) or ends with the partial file tail (last
/// segment). The returned extents cover exactly `ceil(seg.len()/blksz)`
/// lclusters and every pcluster stays inside the segment.
fn compress_segment(seg: &[u8], o: &ZCompressOpts) -> Result<Vec<Extent>> {
    let blksz = 1usize << o.blkszbits;
    let budget_bytes = (o.max_pcluster_blocks as usize).saturating_mul(blksz);
    let n_lclusters = ((seg.len() + blksz - 1) / blksz) as u32;
    let hc = hc_level(o.alg, o.level);

    let mut extents: Vec<Extent> = Vec::new();
    let mut buf: Vec<u8> = Vec::new();
    let mut pos_lc: u32 = 0;

    while pos_lc < n_lclusters {
        let remaining_lc = n_lclusters - pos_lc;
        let start = pos_lc as usize * blksz;
        let remaining_bytes = seg.len() - start;

        // Bulk plain fast path for already-compressed data.
        if remaining_lc >= 2 && incompressible_window(&seg[start..], budget_bytes) {
            let k = remaining_lc.min(o.max_pcluster_blocks).max(1);
            push_plain_run(&mut extents, seg, start, k, blksz);
            pos_lc += k;
            continue;
        }

        if let Some(lvl) = hc {
            // Single-pass destSize over the rest of the segment: stops
            // once the output budget is full, so incompressible tails
            // are not scanned to EOF.
            let consumed = crate::lz4hc::compress_dest_size_cached(
                &seg[start..],
                budget_bytes,
                lvl,
                &mut buf,
            );
            if consumed >= remaining_bytes {
                // Whole remainder (incl. any partial tail) fits the
                // budget: `buf` is its exact compression.
                let pblocks = ceil_blocks(buf.len(), blksz);
                if remaining_lc >= 2 && buf.len() <= budget_bytes && pblocks < remaining_lc {
                    push_compressed(
                        &mut extents,
                        &buf,
                        remaining_lc,
                        pblocks,
                        blksz,
                        o.zero_padding,
                    );
                    pos_lc = n_lclusters;
                    continue;
                }
            }

            // `buf` is the exact compression of `consumed` input bytes.
            // The linear estimate `c_per_lc` bytes of output per
            // lcluster tells us (a) whether any k can save a block at
            // all and (b) the smallest k that can. Verify at most two
            // candidates with an exact-length pass.
            let k_fit = (consumed / blksz) as u32;
            let k_max = k_fit.min(remaining_lc);
            let mut chosen: Option<(u32, u32)> = None;
            if k_max >= 2 && k_fit >= 1 {
                let c_per_lc = (buf.len() + k_fit as usize - 1) / k_fit as usize;
                if c_per_lc < blksz {
                    let gain = blksz - c_per_lc;
                    let need = ((blksz + gain - 1) / gain) as u32;
                    if need <= k_max {
                        let cands: [u32; 2] = [k_max, need];
                        let n = if need == k_max { 1 } else { 2 };
                        for &k in &cands[..n] {
                            let want = (k as usize * blksz).min(remaining_bytes);
                            if want <= blksz {
                                continue;
                            }
                            let c2 = crate::lz4hc::compress_dest_size_cached(
                                &seg[start..start + want],
                                budget_bytes,
                                lvl,
                                &mut buf,
                            );
                            if c2 == want && buf.len() <= budget_bytes {
                                let pblocks = ceil_blocks(buf.len(), blksz);
                                if pblocks < k {
                                    chosen = Some((k, pblocks));
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            match chosen {
                Some((k, pblocks)) => {
                    push_compressed(
                        &mut extents,
                        &buf,
                        k,
                        pblocks,
                        blksz,
                        o.zero_padding,
                    );
                    pos_lc += k;
                }
                None => {
                    // Nothing saves at this spot: store the window plain.
                    let k = remaining_lc.min(o.max_pcluster_blocks).max(1);
                    push_plain_run(&mut extents, seg, start, k, blksz);
                    pos_lc += k;
                }
            }
            continue;
        }

        match find_generic(
            seg,
            start,
            pos_lc,
            remaining_lc,
            blksz,
            budget_bytes,
            o.alg,
            o.level,
        )? {
            Some((k, comp, pblocks)) => {
                push_compressed(&mut extents, &comp, k, pblocks, blksz, o.zero_padding);
                pos_lc += k;
            }
            None => {
                push_plain(&mut extents, seg, start, blksz);
                pos_lc += 1;
            }
        }
    }
    Ok(extents)
}

/// Serialises extents (in order) into a [`ZFile`], or `None` when the
/// result would not save any block overall.
fn assemble(extents: &[Extent], n_lclusters: u32, o: &ZCompressOpts, blksz: usize) -> Option<ZFile> {
    let nblocks: u32 = extents.iter().map(|e| e.pblocks).sum();
    if nblocks >= n_lclusters {
        return None;
    }
    let big_pcluster = extents.iter().any(|e| !e.plain && e.pblocks > 1);

    let mut out_data: Vec<u8> = Vec::with_capacity(nblocks as usize * blksz);
    let mut indexes: Vec<[u8; 8]> = Vec::with_capacity(n_lclusters as usize);
    let mut rel_blk: u32 = 0;
    for e in extents {
        if e.plain {
            let mut di = [0u8; 8];
            di[0..2].copy_from_slice(&TYPE_PLAIN.to_le_bytes());
            di[2..4].copy_from_slice(&0u16.to_le_bytes());
            di[4..8].copy_from_slice(&rel_blk.to_le_bytes());
            indexes.push(di);
        } else {
            let k = e.input_lclusters;
            let mut di = [0u8; 8];
            di[0..2].copy_from_slice(&TYPE_HEAD1.to_le_bytes());
            di[2..4].copy_from_slice(&0u16.to_le_bytes());
            di[4..8].copy_from_slice(&rel_blk.to_le_bytes());
            indexes.push(di);
            for j in 1..k {
                let mut di = [0u8; 8];
                di[0..2].copy_from_slice(&TYPE_NONHEAD.to_le_bytes());
                di[2..4].copy_from_slice(&0u16.to_le_bytes());
                let delta0: u16 = if j == 1 && big_pcluster {
                    // With big pcluster every pcluster spanning >1 lcluster must carry CBLKCNT,
                    // even when it is a single block (kernel and zmap reject delta0 == 1 without it).
                    LI_D0_CBLKCNT | (e.pblocks as u16)
                } else if j >= LI_D0_CBLKCNT as u32 {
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

    let advise: u16 = if big_pcluster { ADVISE_BIG_PCLUSTER_1 } else { 0 };
    let mut meta = vec![0u8; 16];
    meta[0..4].copy_from_slice(&0u32.to_le_bytes());
    meta[4..6].copy_from_slice(&advise.to_le_bytes());
    meta[6] = disk_alg(o.alg) & 0xf;
    meta[7] = 0;
    for di in &indexes {
        meta.extend_from_slice(di);
    }

    Some(ZFile {
        meta,
        data: out_data,
        nblocks,
        big_pcluster,
    })
}

fn segment_lclusters(blksz: usize) -> u32 {
    (SEGMENT_BYTES / blksz).max(1) as u32
}

/// Validates options and returns `(blksz, n_lclusters)`; `n_lclusters`
/// is 0 when the input is smaller than one block (caller returns
/// `Ok(None)`).
fn prep(data: &[u8], o: &ZCompressOpts) -> Result<(usize, u32)> {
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
        return Ok((blksz, 0));
    }
    let n_lclusters = ((data.len() + blksz - 1) / blksz) as u32;
    Ok((blksz, n_lclusters))
}

/// Compresses one file. Returns `None` when the file is smaller than one
/// block or when compression would not save at least one block overall
/// (the caller then stores it uncompressed).
///
/// The file is split into independent lcluster-aligned segments and
/// compressed sequentially; [`compress_file_parallel`] produces exactly
/// the same bytes with the segments on worker threads.
pub fn compress_file(data: &[u8], o: &ZCompressOpts) -> Result<Option<ZFile>> {
    let (blksz, n_lclusters) = prep(data, o)?;
    if n_lclusters == 0 {
        return Ok(None);
    }
    let seg_lc = segment_lclusters(blksz);
    let mut extents: Vec<Extent> = Vec::new();
    let mut start_lc = 0u32;
    while start_lc < n_lclusters {
        let count = (n_lclusters - start_lc).min(seg_lc);
        let start = start_lc as usize * blksz;
        let end = ((start_lc + count) as usize * blksz).min(data.len());
        extents.extend(compress_segment(&data[start..end], o)?);
        start_lc += count;
    }
    Ok(assemble(&extents, n_lclusters, o, blksz))
}

/// Same as [`compress_file`], but the independent segments are
/// compressed concurrently on up to `threads` worker threads. The
/// result is byte-identical to the serial path because each segment is
/// a pure function of its own input bytes.
pub fn compress_file_parallel(
    data: &[u8],
    o: &ZCompressOpts,
    threads: usize,
) -> Result<Option<ZFile>> {
    let (blksz, n_lclusters) = prep(data, o)?;
    if n_lclusters == 0 {
        return Ok(None);
    }
    let seg_lc = segment_lclusters(blksz);
    let n_segments = n_lclusters.div_ceil(seg_lc) as usize;
    let threads = threads.max(1).min(n_segments);
    if threads <= 1 {
        return compress_file(data, o);
    }

    let next = AtomicUsize::new(0);
    let collected: Mutex<Vec<(usize, Vec<Extent>)>> =
        Mutex::new(Vec::with_capacity(n_segments));
    let failure: Mutex<Option<DnaError>> = Mutex::new(None);

    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= n_segments {
                    break;
                }
                let start_lc = i as u32 * seg_lc;
                let count = (n_lclusters - start_lc).min(seg_lc);
                let start = start_lc as usize * blksz;
                let end = ((start_lc + count) as usize * blksz).min(data.len());
                match compress_segment(&data[start..end], o) {
                    Ok(ext) => collected.lock().unwrap().push((i, ext)),
                    Err(e) => {
                        let mut f = failure.lock().unwrap();
                        if f.is_none() {
                            *f = Some(e);
                        }
                    }
                }
            });
        }
    });

    if let Some(e) = failure.into_inner().unwrap() {
        return Err(e);
    }
    let mut items = collected.into_inner().unwrap();
    items.sort_by_key(|(i, _)| *i);
    let mut extents: Vec<Extent> = Vec::new();
    for (_, ext) in items {
        extents.extend(ext);
    }
    Ok(assemble(&extents, n_lclusters, o, blksz))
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
        // The zmap header + all lcluster indexes live at offset 64 and
        // can span several blocks for a big file; the data starts at the
        // next block boundary and the indexes are relocated to it.
        let meta_end = 64 + zf.meta.len();
        let base_blocks = meta_end.div_ceil(BLKSZ).max(1);
        zf.relocate(base_blocks as u32);
        let mut img = vec![0u8; base_blocks * BLKSZ];
        img[64..meta_end].copy_from_slice(&zf.meta);
        img.extend_from_slice(&zf.data);
        let reader = MemReader(img);

        let mut sb_feature_incompat: u32 = 0x1;
        if zf.big_pcluster {
            sb_feature_incompat |= 0x2;
        }
        let inode = zmap::ZInode {
            nid: 1,
            inode_pos: 0,
            inode_isize: 64,
            xattr_isize: 0,
            datalayout: 1,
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
        for maxp in [1u32, 16u32] {
            roundtrip_level(ALG_LZ4, Some(9), maxp, &data);
            roundtrip_level(ALG_LZ4HC, Some(12), maxp, &data);
        }
    }

    #[test]
    fn lz4hc_smaller_than_fast_lz4() {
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
        roundtrip(ALG_LZ4HC, 16, &data);
    }

    /// mkerofs-speed regression: 8 MiB of mixed vendor-like data via
    /// the lz4hc pcluster path must finish well within budget in
    /// release (< 5 s; the old binary-search path took minutes) and
    /// roundtrip through the EROFS reader. Ignored in debug builds,
    /// where unoptimised code cannot meet the budget.
    #[test]
    #[cfg_attr(debug_assertions, ignore)]
    fn lz4hc_8mib_mixed_within_budget_and_roundtrips() {
        let mut data: Vec<u8> = Vec::with_capacity(8 * 1024 * 1024);
        // Text-like / config-like runs, repeated blobs, random spans
        // and zero spans, interleaved like a vendor tree.
        let mut seed = 0xabcd_1234_5678_9ef0u64;
        while data.len() < 8 * 1024 * 1024 {
            match (data.len() / (256 * 1024)) % 4 {
                0 => {
                    for i in 0..256 * 1024u32 {
                        data.push(((i * 7 + i / 251 + (i >> 8)) & 0xff) as u8);
                    }
                }
                1 => data.extend_from_slice(&random_bytes(256 * 1024, seed)),
                2 => {
                    let pat = random_bytes(1024, seed ^ 0x7777);
                    for _ in 0..256 {
                        data.extend_from_slice(&pat);
                    }
                }
                _ => data.extend(std::iter::repeat(0u8).take(256 * 1024)),
            }
            seed = seed.wrapping_mul(0x2545_f491_4f6c_dd1d).wrapping_add(1);
        }
        data.truncate(8 * 1024 * 1024);
        let opts = ZCompressOpts {
            alg: ALG_LZ4HC,
            level: Some(9),
            blkszbits: BLKSZBITS,
            max_pcluster_blocks: 16,
            zero_padding: true,
        };
        let t0 = std::time::Instant::now();
        let zf = compress_file(&data, &opts).unwrap();
        let elapsed = t0.elapsed();
        let zf = zf.expect("8 MiB mixed data must compress");
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "lz4hc pcluster path too slow: {elapsed:?} for 8 MiB"
        );
        assert!(zf.big_pcluster, "-C 65536 (16 blocks) should use big pclusters");
        // Full roundtrip through the existing EROFS reader/zmap path.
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
        assert_eq!(enc[0], !93u8);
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
        let nlc = round_up(data.len(), BLKSZ) / BLKSZ;
        assert_eq!(zf.meta.len(), 16 + nlc * 8);
        assert_eq!(zf.meta[6], ALG_LZ4);
        assert_eq!(zf.meta[7], 0);
        assert!(zf.meta[8..16].iter().all(|&b| b == 0));
        assert!(!zf.big_pcluster);
    }

    /// erofs-check-cli: parallel segment compression must be
    /// byte-identical to the serial path, for every thread count.
    #[test]
    fn parallel_matches_serial() {
        // > 1 segment (4 MiB): zeros, a repeated 4 KiB pattern and an
        // incompressible tail, like a mixed vendor file.
        let mut data: Vec<u8> = Vec::with_capacity(5 * 1024 * 1024);
        data.extend(std::iter::repeat(0u8).take(2 * 1024 * 1024));
        let pat = random_bytes(4096, 0x5555_aaaa_1234_9876);
        while data.len() < 4 * 1024 * 1024 {
            data.extend_from_slice(&pat);
        }
        data.extend_from_slice(&random_bytes(1024 * 1024, 0x0f0f_1234_5678_9abc));
        let opts = ZCompressOpts {
            alg: ALG_LZ4HC,
            level: Some(9),
            blkszbits: BLKSZBITS,
            max_pcluster_blocks: 16,
            zero_padding: true,
        };
        let serial = compress_file(&data, &opts).unwrap().unwrap();
        for threads in [2usize, 3, 8] {
            let par = compress_file_parallel(&data, &opts, threads).unwrap().unwrap();
            assert_eq!(par.meta, serial.meta, "meta differs with {threads} threads");
            assert_eq!(par.data, serial.data, "data differs with {threads} threads");
            assert_eq!(par.nblocks, serial.nblocks);
            assert_eq!(par.big_pcluster, serial.big_pcluster);
        }
        roundtrip(ALG_LZ4HC, 16, &data);
    }
}
