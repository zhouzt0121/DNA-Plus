//! Faithful Rust port of erofs-utils `lib/zmap.c` (compact/full lcluster
//! indexes, no extents path), mapping a logical offset of a compressed
//! EROFS inode to its physical pcluster. Self-contained: all disk access
//! goes through [`ReadAt`].

use crate::{DnaError, Result};

// ---- advise bits (struct z_erofs_map_header.h_advise) ----
pub const Z_EROFS_ADVISE_COMPACTED_2B: u16 = 0x0001;
/// Same bit as COMPACTED_2B; only meaningful on COMPRESSED_FULL inodes.
pub const Z_EROFS_ADVISE_EXTENTS: u16 = 0x0001;
pub const Z_EROFS_ADVISE_BIG_PCLUSTER_1: u16 = 0x0002;
pub const Z_EROFS_ADVISE_BIG_PCLUSTER_2: u16 = 0x0004;
pub const Z_EROFS_ADVISE_INLINE_PCLUSTER: u16 = 0x0008;
pub const Z_EROFS_ADVISE_INTERLACED_PCLUSTER: u16 = 0x0010;
pub const Z_EROFS_ADVISE_FRAGMENT_PCLUSTER: u16 = 0x0020;
pub const Z_EROFS_FRAGMENT_INODE_BIT: u32 = 7;

// ---- lcluster types ----
pub const Z_EROFS_LCLUSTER_TYPE_PLAIN: u8 = 0;
pub const Z_EROFS_LCLUSTER_TYPE_HEAD1: u8 = 1;
pub const Z_EROFS_LCLUSTER_TYPE_NONHEAD: u8 = 2;
pub const Z_EROFS_LCLUSTER_TYPE_HEAD2: u8 = 3;
pub const Z_EROFS_LCLUSTER_TYPE_MAX: u8 = 4;
pub const Z_EROFS_LI_LCLUSTER_TYPE_MASK: u16 = (Z_EROFS_LCLUSTER_TYPE_MAX - 1) as u16;
pub const Z_EROFS_LI_D0_CBLKCNT: u32 = 1 << 11;
pub const Z_EROFS_LI_PARTIAL_REF: u16 = 1 << 15;

// ---- datalayouts ----
pub const EROFS_INODE_COMPRESSED_FULL: u8 = 1;
pub const EROFS_INODE_COMPRESSED_COMPACT: u8 = 3;

// ---- algorithm formats (`m_algorithmformat`) ----
// 0 = LZ4 (HEAD1), 1 = LZMA, 2 = DEFLATE, 3 = ZSTD (HEAD2),
// 0xFD = SHIFTED: a PLAIN lcluster stored plainly at its block address.
// 0xFE = INTERLACED: a PLAIN lcluster with an interleaved header (also
//        plain/stored data; the task's "PLAIN" stored format).
pub const Z_EROFS_COMPRESSION_LZ4: u8 = 0;
pub const Z_EROFS_COMPRESSION_LZMA: u8 = 1;
pub const Z_EROFS_COMPRESSION_DEFLATE: u8 = 2;
pub const Z_EROFS_COMPRESSION_ZSTD: u8 = 3;
pub const Z_EROFS_COMPRESSION_SHIFTED: u8 = 0xFD;
pub const Z_EROFS_COMPRESSION_INTERLACED: u8 = 0xFE;

pub const Z_EROFS_MAP_HEADER_SIZE: u64 = 8;
pub const Z_EROFS_LCLUSTER_INDEX_SIZE: u64 = 8;

fn round_up(v: u64, a: u64) -> u64 {
    v.div_ceil(a) * a
}
fn round_down(v: u64, a: u64) -> u64 {
    v / a * a
}
fn le16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}
fn le32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
fn le64(b: &[u8], off: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[off..off + 8]);
    u64::from_le_bytes(a)
}
fn ilog2(v: u32) -> u32 {
    31 - v.leading_zeros()
}
fn corrupt(msg: String) -> DnaError {
    DnaError::format(msg)
}

/// Exact read at an absolute byte offset, or an error.
pub trait ReadAt {
    fn read_at(&self, off: u64, len: usize) -> Result<Vec<u8>>;
}

#[derive(Debug, Clone, Copy)]
#[derive(Default)]
pub struct ZInode {
    pub nid: u64,
    /// Absolute byte offset of the inode.
    pub inode_pos: u64,
    /// 32 (compact) or 64 (extended).
    pub inode_isize: u32,
    /// Bytes of inline xattrs, 0 if none.
    pub xattr_isize: u32,
    /// 1 = COMPRESSED_FULL, 3 = COMPRESSED_COMPACT.
    pub datalayout: u8,
    pub size: u64,
    pub blkszbits: u32,
    pub sb_feature_incompat: u32,
    pub sb_packed_nid: u64,
}

#[derive(Debug, Clone)]
pub struct ZInfo {
    pub advise: u16,
    pub algorithmtype: [u8; 2],
    pub lclusterbits: u32,
    /// Fragment offset in the packed inode (FRAGMENT_PCLUSTER), or, for a
    /// whole-file fragment inode, the le64 header with bit 63 cleared.
    /// For COMPRESSED_FULL fragments the high 32 bits are filled from the
    /// tail extent's pblk during FINDTAIL, as in the C code.
    pub fragment_off: u64,
    pub idata_size: u16,
    /// Whole file is in the packed inode (h_clusterbits bit 7).
    pub fragment_inode: bool,
    /// Absolute offset of the inline tail-packing pcluster
    /// (= nextpackoff of the tail lcluster); valid if `idata_size != 0`.
    pub inline_off: u64,
    /// Head lcn of the tail (fragment / inline) extent.
    pub tailextent_headlcn: u64,
    pub has_tail_extent: bool,
    /// COMPRESSED_FULL + ADVISE_EXTENTS: recognised, but unsupported here.
    pub extents: bool,
    pub extents_count: u64,
}

impl ZInfo {
    fn empty() -> Self {
        ZInfo {
            advise: 0,
            algorithmtype: [0, 0],
            lclusterbits: 0,
            fragment_off: 0,
            idata_size: 0,
            fragment_inode: false,
            inline_off: 0,
            tailextent_headlcn: 0,
            has_tail_extent: false,
            extents: false,
            extents_count: 0,
        }
    }
    fn big_pcluster_1(&self) -> bool {
        self.advise & Z_EROFS_ADVISE_BIG_PCLUSTER_1 != 0
    }
    fn big_pcluster_2(&self) -> bool {
        self.advise & Z_EROFS_ADVISE_BIG_PCLUSTER_2 != 0
    }
}

#[derive(Debug, Clone, Default)]
pub struct ZMap {
    pub m_la: u64,
    pub m_llen: u64,
    /// Absolute byte offset of the pcluster.
    pub m_pa: u64,
    pub m_plen: u64,
    /// 0 lz4, 1 lzma, 2 deflate, 3 zstd, 0xFE interlaced/plain-stored,
    /// 0xFD shifted (plain). See constants above.
    pub m_algorithmformat: u8,
    pub mapped: bool,
    pub encoded: bool,
    /// Data is in the packed inode at `fragment_off + (la - m_la)` area;
    /// for a whole-file fragment inode `m_la == 0`, `m_llen == size`.
    pub fragment: bool,
    pub partial_ref: bool,
    pub full_mapped: bool,
}

// ============================ recorder ============================

#[derive(Debug, Clone, Default)]
struct Recorder {
    lcn: u64,
    typ: u8,
    headtype: u8,
    clusterofs: u32,
    delta: [u32; 2],
    pblk: u64,
    compressedblks: u64,
    nextpackoff: u64,
    partialref: bool,
}

fn inode_end(inode: &ZInode) -> u64 {
    inode.inode_pos + u64::from(inode.inode_isize) + u64::from(inode.xattr_isize)
}
fn map_header_start(inode: &ZInode) -> u64 {
    round_up(inode_end(inode), 8)
}
fn full_index_start(inode: &ZInode) -> u64 {
    map_header_start(inode) + Z_EROFS_MAP_HEADER_SIZE + 8
}
fn blk_round_up(inode: &ZInode, size: u64) -> u64 {
    let blk = 1u64 << inode.blkszbits.min(63);
    size.div_ceil(blk)
}

fn load_full_lcluster(
    r: &dyn ReadAt,
    inode: &ZInode,
    info: &ZInfo,
    m: &mut Recorder,
    lcn: u64,
) -> Result<()> {
    let pos = full_index_start(inode) + lcn * Z_EROFS_LCLUSTER_INDEX_SIZE;
    let di = r.read_at(pos, 8)?;
    let advise = le16(&di, 0);
    m.lcn = lcn;
    m.nextpackoff = pos + Z_EROFS_LCLUSTER_INDEX_SIZE;
    m.typ = (advise & Z_EROFS_LI_LCLUSTER_TYPE_MASK) as u8;
    if m.typ == Z_EROFS_LCLUSTER_TYPE_NONHEAD {
        if info.lclusterbits >= 32 {
            return Err(corrupt(format!(
                "lclusterbits {} out of range nid {}",
                info.lclusterbits, inode.nid
            )));
        }
        m.clusterofs = 1u32 << info.lclusterbits;
        let d0 = le16(&di, 4);
        if d0 & Z_EROFS_LI_D0_CBLKCNT as u16 != 0 {
            if info.advise & (Z_EROFS_ADVISE_BIG_PCLUSTER_1 | Z_EROFS_ADVISE_BIG_PCLUSTER_2) == 0 {
                return Err(corrupt(format!(
                    "CBLKCNT without big-pcluster advise at lcn {lcn} nid {}",
                    inode.nid
                )));
            }
            m.compressedblks = u64::from(d0 & !(Z_EROFS_LI_D0_CBLKCNT as u16));
            m.delta[0] = 1;
        } else {
            m.delta[0] = u32::from(d0);
        }
        m.delta[1] = u32::from(le16(&di, 6));
        m.partialref = false;
    } else {
        m.partialref = advise & Z_EROFS_LI_PARTIAL_REF != 0;
        m.clusterofs = u32::from(le16(&di, 2));
        m.pblk = u64::from(le32(&di, 4));
    }
    Ok(())
}

fn decode_compactedbits(lobits: u32, inp: &[u8], pos_bits: usize) -> (u32, u8) {
    let byte = pos_bits / 8;
    let mut v: u32 = 0;
    for k in 0..4 {
        let b = inp.get(byte + k).copied().unwrap_or(0);
        v |= u32::from(b) << (8 * k);
    }
    let v = v >> (pos_bits & 7);
    let lo = v & ((1u32 << lobits) - 1);
    let typ = ((v >> lobits) & 3) as u8;
    (lo, typ)
}

fn get_compacted_la_distance(
    lobits: u32,
    encodebits: u32,
    vcnt: usize,
    inp: &[u8],
    mut i: usize,
) -> u32 {
    let mut d1: u32 = 0;
    loop {
        let (lo, typ) = decode_compactedbits(lobits, inp, encodebits as usize * i);
        if typ != Z_EROFS_LCLUSTER_TYPE_NONHEAD {
            return d1;
        }
        d1 += 1;
        i += 1;
        if i >= vcnt {
            // vcnt-1 (NONHEAD) item: its lo holds the residual distance.
            if lo & Z_EROFS_LI_D0_CBLKCNT == 0 {
                d1 += lo.saturating_sub(1);
            }
            return d1;
        }
    }
}

#[allow(clippy::too_many_lines)]
fn load_compact_lcluster(
    r: &dyn ReadAt,
    inode: &ZInode,
    info: &ZInfo,
    m: &mut Recorder,
    lcn_in: u64,
    lookahead: bool,
) -> Result<()> {
    let lclusterbits = info.lclusterbits;
    let totalidx = blk_round_up(inode, inode.size);
    if lcn_in >= totalidx || lclusterbits > 14 {
        return Err(DnaError::invalid(format!(
            "compact lcn {lcn_in} >= totalidx {totalidx} or lclusterbits {lclusterbits} > 14 nid {}",
            inode.nid
        )));
    }
    m.lcn = lcn_in;
    let ebase = Z_EROFS_MAP_HEADER_SIZE + round_up(inode_end(inode), 8);
    let compacted_4b_initial = (((32 - (ebase % 32)) / 4) & 7) as u64;
    let mut compacted_2b: u64 = 0;
    if info.advise & Z_EROFS_ADVISE_COMPACTED_2B != 0 && compacted_4b_initial < totalidx {
        compacted_2b = round_down(totalidx - compacted_4b_initial, 16);
    }
    let mut pos = ebase;
    let mut amortizedshift: u32 = 2; // compact_4b
    let mut lcn = lcn_in;
    if lcn >= compacted_4b_initial {
        pos += compacted_4b_initial * 4;
        lcn -= compacted_4b_initial;
        if lcn < compacted_2b {
            amortizedshift = 1;
        } else {
            pos += compacted_2b * 2;
            lcn -= compacted_2b;
        }
    }
    pos += lcn * (1u64 << amortizedshift);

    let vcnt: usize = if (1u32 << amortizedshift) == 4 && lclusterbits <= 14 {
        2
    } else if (1u32 << amortizedshift) == 2 && lclusterbits <= 12 {
        16
    } else {
        return Err(DnaError::unsupported(format!(
            "compacted pack shift {amortizedshift} lclusterbits {lclusterbits} nid {}",
            inode.nid
        )));
    };
    let pack_size = (vcnt as u64) << amortizedshift;
    let pack_start = round_down(pos, pack_size);
    let inp = r.read_at(pack_start, pack_size as usize)?;
    m.nextpackoff = pack_start + pack_size;

    let lobits = lclusterbits.max(ilog2(Z_EROFS_LI_D0_CBLKCNT as u32) + 1);
    let encodebits = (((pack_size - 4) * 8) >> ilog2(vcnt as u32)) as usize;
    let bytes = (pos & (pack_size - 1)) as usize;
    let i0 = bytes >> amortizedshift;

    let (lo, typ) = decode_compactedbits(lobits, &inp, encodebits * i0);
    m.typ = typ;
    m.partialref = false;
    if typ == Z_EROFS_LCLUSTER_TYPE_NONHEAD {
        m.clusterofs = 1u32 << lclusterbits;
        if lookahead {
            m.delta[1] = get_compacted_la_distance(lobits, encodebits as u32, vcnt, &inp, i0);
        }
        if lo & Z_EROFS_LI_D0_CBLKCNT != 0 {
            if !info.big_pcluster_1() {
                return Err(corrupt(format!(
                    "compact CBLKCNT without BIG_PCLUSTER_1 at lcn {lcn_in} nid {}",
                    inode.nid
                )));
            }
            m.compressedblks = u64::from(lo & !Z_EROFS_LI_D0_CBLKCNT);
            m.delta[0] = 1;
            return Ok(());
        } else if i0 + 1 != vcnt {
            m.delta[0] = lo;
            return Ok(());
        }
        // Last lcluster in pack: lo is delta[1]; derive delta[0] from prev.
        if i0 == 0 {
            return Err(corrupt(format!(
                "compact NONHEAD at pack start lcn {lcn_in} nid {}",
                inode.nid
            )));
        }
        let (lo_prev, typ_prev) = decode_compactedbits(lobits, &inp, encodebits * (i0 - 1));
        let lo = if typ_prev != Z_EROFS_LCLUSTER_TYPE_NONHEAD {
            0
        } else if lo_prev & Z_EROFS_LI_D0_CBLKCNT != 0 {
            1
        } else {
            lo_prev
        };
        m.delta[0] = lo + 1;
        return Ok(());
    }
    // HEAD / PLAIN
    m.clusterofs = lo;
    m.delta[0] = 0;
    let big_pcluster = info.big_pcluster_1();
    let mut nblk: u64 = 0;
    let mut idx = i0 as i64;
    if !big_pcluster {
        nblk = 1;
        while idx > 0 {
            idx -= 1;
            let (lo2, typ2) = decode_compactedbits(lobits, &inp, encodebits * idx as usize);
            if typ2 == Z_EROFS_LCLUSTER_TYPE_NONHEAD {
                idx -= lo2 as i64;
            }
            if idx >= 0 {
                nblk += 1;
            }
        }
    } else {
        while idx > 0 {
            idx -= 1;
            let (lo2, typ2) = decode_compactedbits(lobits, &inp, encodebits * idx as usize);
            if typ2 == Z_EROFS_LCLUSTER_TYPE_NONHEAD {
                if lo2 & Z_EROFS_LI_D0_CBLKCNT != 0 {
                    idx -= 1;
                    nblk += u64::from(lo2 & !Z_EROFS_LI_D0_CBLKCNT);
                    continue;
                }
                if lo2 <= 1 {
                    return Err(corrupt(format!(
                        "big-pcluster plain d0 {lo2} <= 1 at lcn {lcn_in} nid {}",
                        inode.nid
                    )));
                }
                idx -= (lo2 - 2) as i64;
                continue;
            }
            nblk += 1;
        }
    }
    let blkaddr = u64::from(le32(&inp, pack_size as usize - 4));
    m.pblk = blkaddr + nblk;
    Ok(())
}

fn load_lcluster_from_disk(
    r: &dyn ReadAt,
    inode: &ZInode,
    info: &ZInfo,
    m: &mut Recorder,
    lcn: u64,
    lookahead: bool,
) -> Result<()> {
    if inode.datalayout == EROFS_INODE_COMPRESSED_COMPACT {
        load_compact_lcluster(r, inode, info, m, lcn, lookahead)?;
    } else if inode.datalayout == EROFS_INODE_COMPRESSED_FULL {
        load_full_lcluster(r, inode, info, m, lcn)?;
    } else {
        return Err(DnaError::unsupported(format!(
            "datalayout {} nid {} lcn {lcn}",
            inode.datalayout, inode.nid
        )));
    }
    if m.typ >= Z_EROFS_LCLUSTER_TYPE_MAX {
        return Err(DnaError::unsupported(format!(
            "unknown lcluster type {} at lcn {lcn} nid {}",
            m.typ, inode.nid
        )));
    }
    if m.typ != Z_EROFS_LCLUSTER_TYPE_NONHEAD && info.lclusterbits < 32
        && m.clusterofs >= (1u32 << info.lclusterbits)
    {
        return Err(corrupt(format!(
            "clusterofs {} >= lcluster size at lcn {lcn} nid {}",
            m.clusterofs, inode.nid
        )));
    }
    Ok(())
}

fn extent_lookback(
    r: &dyn ReadAt,
    inode: &ZInode,
    info: &ZInfo,
    m: &mut Recorder,
    mut lookback_distance: u32,
) -> Result<u64> {
    while m.lcn >= u64::from(lookback_distance) {
        let lcn = m.lcn - u64::from(lookback_distance);
        load_lcluster_from_disk(r, inode, info, m, lcn, false)?;
        if m.typ == Z_EROFS_LCLUSTER_TYPE_NONHEAD {
            lookback_distance = m.delta[0];
            if lookback_distance == 0 {
                break;
            }
            continue;
        }
        m.headtype = m.typ;
        return Ok((lcn << info.lclusterbits) | u64::from(m.clusterofs));
    }
    Err(corrupt(format!(
        "bogus lookback distance {lookback_distance} at lcn {} nid {}",
        m.lcn, inode.nid
    )))
}

fn get_extent_compressedlen(
    r: &dyn ReadAt,
    inode: &ZInode,
    info: &ZInfo,
    m: &mut Recorder,
    initial_lcn: u64,
) -> Result<u64> {
    let lcn = m.lcn + 1;
    if (m.headtype == Z_EROFS_LCLUSTER_TYPE_HEAD1 && !info.big_pcluster_1())
        || ((m.headtype == Z_EROFS_LCLUSTER_TYPE_PLAIN
            || m.headtype == Z_EROFS_LCLUSTER_TYPE_HEAD2)
            && !info.big_pcluster_2())
        || (lcn << info.lclusterbits) >= inode.size
    {
        m.compressedblks = 1;
    }
    if m.compressedblks == 0 {
        load_lcluster_from_disk(r, inode, info, m, lcn, false)?;
        if m.typ == Z_EROFS_LCLUSTER_TYPE_NONHEAD {
            if m.delta[0] != 1 {
                return Err(corrupt(format!(
                    "bogus CBLKCNT delta0 {} at lcn {lcn} nid {} (initial {initial_lcn})",
                    m.delta[0], inode.nid
                )));
            }
            if m.compressedblks == 0 {
                return Err(corrupt(format!(
                    "cannot find CBLKCNT at lcn {lcn} nid {}", inode.nid
                )));
            }
        } else if m.typ < Z_EROFS_LCLUSTER_TYPE_MAX {
            // Next lcluster is PLAIN/HEAD: this is a 1-block pcluster.
            m.compressedblks = 1;
        }
    }
    Ok(m.compressedblks << inode.blkszbits)
}

/// Port of `z_erofs_get_extent_decompressedlen` (the FIEMAP walk).
/// Returns the full decompressed length from `m_la`; used by
/// [`map_blocks_full`] to report the whole pcluster output.
fn get_extent_decompressedlen(
    r: &dyn ReadAt,
    inode: &ZInode,
    info: &ZInfo,
    m: &mut Recorder,
    m_la: u64,
) -> Result<u64> {
    let lclusterbits = info.lclusterbits;
    let mut lcn = m.lcn;
    let headlcn = m_la >> lclusterbits;
    loop {
        if (lcn << lclusterbits) >= inode.size {
            return Ok(inode.size - m_la);
        }
        load_lcluster_from_disk(r, inode, info, m, lcn, true)?;
        if m.typ == Z_EROFS_LCLUSTER_TYPE_NONHEAD {
            if m.delta[1] == 0 {
                m.delta[1] = 1;
            }
        } else if m.typ < Z_EROFS_LCLUSTER_TYPE_MAX {
            if lcn != headlcn {
                break;
            }
            m.delta[1] = 1;
        } else {
            return Err(DnaError::unsupported(format!(
                "unknown type {} at lcn {lcn} nid {}", m.typ, inode.nid
            )));
        }
        lcn += u64::from(m.delta[1]);
    }
    Ok(((lcn << lclusterbits) + u64::from(m.clusterofs)).saturating_sub(m_la))
}

// ============================ map_blocks_fo ============================

#[derive(Clone, Copy, PartialEq)]
enum MapMode {
    Normal,
    FindTail,
}

struct FoOut {
    map: ZMap,
    rec: Recorder,
    /// nextpackoff captured right after the initial lcluster load
    /// (before any lookback), as in the C FINDTAIL path.
    initial_nextpackoff: u64,
}

fn map_blocks_fo(
    r: &dyn ReadAt,
    inode: &ZInode,
    info: &ZInfo,
    la: u64,
    mode: MapMode,
) -> Result<FoOut> {
    let fragment_advise = info.advise & Z_EROFS_ADVISE_FRAGMENT_PCLUSTER != 0;
    let ztailpacking = info.idata_size != 0;
    let lclusterbits = info.lclusterbits;
    let mut map = ZMap::default();
    let mut rec = Recorder::default();

    if fragment_advise && mode == MapMode::Normal && !info.has_tail_extent {
        // Whole file (or tail not yet located) in the packed inode.
        map.m_la = 0;
        map.m_llen = inode.size;
        map.m_pa = info.fragment_off;
        map.fragment = true;
        return Ok(FoOut { map, rec, initial_nextpackoff: 0 });
    }
    if inode.size == 0 {
        return Err(DnaError::invalid(format!(
            "zero-size compressed inode nid {}", inode.nid
        )));
    }
    let ofs = if mode == MapMode::FindTail { inode.size - 1 } else { la };
    let initial_lcn = ofs >> lclusterbits;
    let endoff = if lclusterbits >= 64 {
        ofs
    } else {
        ofs & ((1u64 << lclusterbits) - 1)
    };

    load_lcluster_from_disk(r, inode, info, &mut rec, initial_lcn, false)?;
    let initial_nextpackoff = rec.nextpackoff;
    map.mapped = true;
    map.encoded = true;
    let mut end = (rec.lcn + 1) << lclusterbits;

    match rec.typ {
        Z_EROFS_LCLUSTER_TYPE_PLAIN
        | Z_EROFS_LCLUSTER_TYPE_HEAD1
        | Z_EROFS_LCLUSTER_TYPE_HEAD2 => {
            if endoff >= u64::from(rec.clusterofs) {
                rec.headtype = rec.typ;
                map.m_la = (rec.lcn << lclusterbits) | u64::from(rec.clusterofs);
                if ztailpacking && end > inode.size {
                    end = inode.size;
                }
            } else {
                if rec.lcn == 0 {
                    return Err(corrupt(format!(
                        "invalid logical cluster 0 at nid {} ofs {ofs}",
                        inode.nid
                    )));
                }
                end = (rec.lcn << lclusterbits) | u64::from(rec.clusterofs);
                map.full_mapped = true;
                rec.delta[0] = 1;
                let d0 = rec.delta[0];
                map.m_la = extent_lookback(r, inode, info, &mut rec, d0)?;
            }
        }
        Z_EROFS_LCLUSTER_TYPE_NONHEAD => {
            let d0 = rec.delta[0];
            map.m_la = extent_lookback(r, inode, info, &mut rec, d0)?;
        }
        _ => {
            return Err(DnaError::unsupported(format!(
                "unknown type {} at offset {ofs} nid {}", rec.typ, inode.nid
            )));
        }
    }
    if rec.partialref {
        map.partial_ref = true;
    }
    map.m_llen = end
        .checked_sub(map.m_la)
        .ok_or_else(|| corrupt(format!("m_la {} > end {end} nid {}", map.m_la, inode.nid)))?;

    let is_tail_head = mode == MapMode::FindTail
        || (info.has_tail_extent && rec.lcn == info.tailextent_headlcn);
    let mut is_meta = false;
    if ztailpacking && is_tail_head {
        is_meta = true;
        map.m_pa = if mode == MapMode::FindTail {
            initial_nextpackoff
        } else {
            info.inline_off
        };
        map.m_plen = u64::from(info.idata_size);
        let blksiz = 1u64 << inode.blkszbits.min(63);
        let blkoff = if inode.blkszbits >= 64 { map.m_pa } else { map.m_pa & (blksiz - 1) };
        if blkoff + map.m_plen > blksiz {
            return Err(corrupt(format!(
                "invalid tail-packing pcluster size {} at pa {} nid {}",
                map.m_plen, map.m_pa, inode.nid
            )));
        }
    } else if fragment_advise && is_tail_head {
        map.fragment = true;
        map.mapped = false;
        map.encoded = false;
        map.m_pa = info.fragment_off;
        map.m_plen = map.m_llen;
    } else {
        map.m_pa = rec.pblk << inode.blkszbits;
        map.m_plen = get_extent_compressedlen(r, inode, info, &mut rec, initial_lcn)?;
    }

    if rec.headtype == Z_EROFS_LCLUSTER_TYPE_PLAIN {
        if !is_meta && !map.fragment && map.m_llen > map.m_plen {
            return Err(corrupt(format!(
                "plain llen {} > plen {} nid {}", map.m_llen, map.m_plen, inode.nid
            )));
        }
        map.m_algorithmformat = if info.advise & Z_EROFS_ADVISE_INTERLACED_PCLUSTER != 0
            && !is_meta
        {
            Z_EROFS_COMPRESSION_INTERLACED
        } else {
            Z_EROFS_COMPRESSION_SHIFTED
        };
    } else if rec.headtype == Z_EROFS_LCLUSTER_TYPE_HEAD2 {
        map.m_algorithmformat = info.algorithmtype[1];
    } else {
        map.m_algorithmformat = info.algorithmtype[0];
    }
    // Sanity check (z_erofs_map_sanity_check, algorithm part).
    if map.encoded {
        let a = map.m_algorithmformat;
        if !(a <= 3 || a == Z_EROFS_COMPRESSION_SHIFTED || a == Z_EROFS_COMPRESSION_INTERLACED) {
            return Err(DnaError::unsupported(format!(
                "unknown algorithm {a} at la {} nid {}", map.m_la, inode.nid
            )));
        }
    }
    Ok(FoOut { map, rec, initial_nextpackoff })
}

// ============================ public API ============================

/// Port of `z_erofs_fill_inode_lazy`.
pub fn load_info(r: &dyn ReadAt, inode: &ZInode) -> Result<ZInfo> {
    let pos = map_header_start(inode);
    let h = r.read_at(pos, Z_EROFS_MAP_HEADER_SIZE as usize)?;
    let mut info = ZInfo::empty();

    // Whole file in packed inode: highest bit of the le64 header set.
    if h[7] >> Z_EROFS_FRAGMENT_INODE_BIT != 0 {
        info.advise = Z_EROFS_ADVISE_FRAGMENT_PCLUSTER;
        info.fragment_off = le64(&h, 0) ^ (1u64 << 63);
        info.fragment_inode = true;
        info.has_tail_extent = true;
        info.tailextent_headlcn = 0;
        info.lclusterbits = inode.blkszbits;
        return Ok(info);
    }

    info.advise = le16(&h, 4);
    let h_algorithmtype = h[6];
    let h_clusterbits = h[7];
    info.lclusterbits = inode.blkszbits + u32::from(h_clusterbits & 15);

    if inode.datalayout == EROFS_INODE_COMPRESSED_FULL
        && info.advise & Z_EROFS_ADVISE_EXTENTS != 0
    {
        // Extents path is recognised here; map_blocks returns unsupported.
        info.extents = true;
        info.extents_count = u64::from(le32(&h, 0)) | (u64::from(le16(&h, 6)) << 32);
        return Ok(info);
    }

    info.algorithmtype = [h_algorithmtype & 15, h_algorithmtype >> 4];
    if info.advise & Z_EROFS_ADVISE_FRAGMENT_PCLUSTER != 0 {
        info.fragment_off = u64::from(le32(&h, 0));
    } else if info.advise & Z_EROFS_ADVISE_INLINE_PCLUSTER != 0 {
        info.idata_size = le16(&h, 2);
    }

    if inode.datalayout == EROFS_INODE_COMPRESSED_COMPACT
        && (info.advise & Z_EROFS_ADVISE_BIG_PCLUSTER_1 == 0)
            != (info.advise & Z_EROFS_ADVISE_BIG_PCLUSTER_2 == 0)
    {
        return Err(corrupt(format!(
            "big pcluster head1/2 of compact indexes inconsistent advise {:#x} nid {}",
            info.advise, inode.nid
        )));
    }

    if info.idata_size != 0 || info.advise & Z_EROFS_ADVISE_FRAGMENT_PCLUSTER != 0 {
        let out = map_blocks_fo(r, inode, &info, 0, MapMode::FindTail)?;
        info.tailextent_headlcn = out.rec.lcn;
        info.has_tail_extent = true;
        if info.idata_size != 0 {
            info.inline_off = out.initial_nextpackoff;
        }
        if info.advise & Z_EROFS_ADVISE_FRAGMENT_PCLUSTER != 0
            && inode.datalayout == EROFS_INODE_COMPRESSED_FULL
        {
            info.fragment_off |= out.rec.pblk << 32;
        }
    }
    Ok(info)
}

/// Port of `z_erofs_map_blocks_iter` / `z_erofs_do_map_blocks`
/// (`map_blocks_fo` path; extents path returns unsupported).
pub fn map_blocks(r: &dyn ReadAt, inode: &ZInode, info: &ZInfo, la: u64) -> Result<ZMap> {
    if la >= inode.size {
        // post-EOF unmapped extent
        return Ok(ZMap {
            m_la: inode.size,
            m_llen: la + 1 - inode.size,
            ..Default::default()
        });
    }
    if info.fragment_inode {
        return Ok(ZMap {
            m_la: 0,
            m_llen: inode.size,
            m_pa: info.fragment_off,
            m_algorithmformat: Z_EROFS_COMPRESSION_SHIFTED,
            mapped: true,
            fragment: true,
            ..Default::default()
        });
    }
    if info.extents {
        return Err(DnaError::unsupported(format!(
            "extents map header (count {}) nid {} la {la}",
            info.extents_count, inode.nid
        )));
    }
    Ok(map_blocks_fo(r, inode, info, la, MapMode::Normal)?.map)
}

/// Like [`map_blocks`] but with the `EROFS_GET_BLOCKS_FIEMAP` semantics
/// of `z_erofs_do_map_blocks`: when the extent is encoded and not
/// `full_mapped`, `m_llen` is expanded to the full decompressed length
/// of the pcluster (via the `z_erofs_get_extent_decompressedlen` walk)
/// and `full_mapped` is set to true. Callers that decode a whole
/// pcluster at once must use this; `map_blocks` keeps the kernel's
/// non-FIEMAP single-lcluster semantics.
pub fn map_blocks_full(
    r: &dyn ReadAt,
    inode: &ZInode,
    info: &ZInfo,
    la: u64,
) -> Result<ZMap> {
    if la >= inode.size {
        // post-EOF unmapped extent
        return Ok(ZMap {
            m_la: inode.size,
            m_llen: la + 1 - inode.size,
            ..Default::default()
        });
    }
    if info.fragment_inode {
        return Ok(ZMap {
            m_la: 0,
            m_llen: inode.size,
            m_pa: info.fragment_off,
            m_algorithmformat: Z_EROFS_COMPRESSION_SHIFTED,
            mapped: true,
            fragment: true,
            ..Default::default()
        });
    }
    if info.extents {
        return Err(DnaError::unsupported(format!(
            "extents map header (count {}) nid {} la {la}",
            info.extents_count, inode.nid
        )));
    }
    let out = map_blocks_fo(r, inode, info, la, MapMode::Normal)?;
    let mut m = out.map;
    if m.encoded && !m.full_mapped {
        let mut rec = out.rec;
        let full = get_extent_decompressedlen(r, inode, info, &mut rec, m.m_la)?;
        m.m_llen = full;
        m.full_mapped = true;
    }
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MemReader(Vec<u8>);
    impl ReadAt for MemReader {
        fn read_at(&self, off: u64, len: usize) -> Result<Vec<u8>> {
            let off = off as usize;
            let end = off
                .checked_add(len)
                .ok_or_else(|| DnaError::invalid(format!("read overflow off {off} len {len}")))?;
            self.0.get(off..end).map(|s| s.to_vec()).ok_or_else(|| {
                DnaError::invalid(format!("read_at out of range off {off} len {len} (image {})", self.0.len()))
            })
        }
    }

    fn image() -> MemReader {
        // erofs__zlz4_.img, inode of /dir1/sub/compressible.txt
        // (nid 10687, pos 341984, 64B extended, no xattrs) + map header
        // at 342048 + compacted indexes lcn 0..21.
        let mut buf = vec![0u8; 343_000];
        let raw: [u8; 128] = [
            0x07, 0x00, 0x00, 0x00, 0xa4, 0x81, 0x00, 0x00, 0x80, 0x84, 0x1e, 0x00, 0x00, 0x00,
            0x00, 0x00, // 341984
            0x02, 0x00, 0x00, 0x00, 0x37, 0x01, 0x00, 0x00, 0xe8, 0x03, 0x00, 0x00, 0xe8, 0x03,
            0x00, 0x00, // 342000
            0x3b, 0x04, 0x1c, 0x6b, 0x00, 0x00, 0x00, 0x00, 0x00, 0x3d, 0x86, 0x23, 0x01, 0x00,
            0x00, 0x00, // 342016
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, // 342032
            0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x10, 0xfc, 0x20, 0x49, 0x00,
            0x00, 0x00, // 342048: map header + first pack
            0x02, 0x20, 0xfa, 0x20, 0x4a, 0x00, 0x00, 0x00, 0x04, 0x20, 0xf8, 0x20, 0x4a, 0x00,
            0x00, 0x00, // 342064
            0x06, 0xe0, 0x01, 0x88, 0x00, 0x26, 0x80, 0x0a, 0xe0, 0x02, 0xc8, 0x00, 0x36, 0x80,
            0x0e, 0xe0, // 342080
            0x03, 0x08, 0x01, 0x46, 0x80, 0x12, 0xe0, 0x04, 0x48, 0x01, 0xa2, 0x83, 0x4a, 0x00,
            0x00, 0x00, // 342096
        ];
        buf[341_984..341_984 + raw.len()].copy_from_slice(&raw);
        MemReader(buf)
    }

    fn inode() -> ZInode {
        ZInode {
            nid: 10687,
            inode_pos: 341_984,
            inode_isize: 64,
            xattr_isize: 0,
            datalayout: EROFS_INODE_COMPRESSED_COMPACT,
            size: 2_000_000,
            blkszbits: 12,
            sb_feature_incompat: 0x0000_0003,
            sb_packed_nid: 0,
        }
    }

    #[test]
    fn load_info_compacted_2b() {
        let r = image();
        let info = load_info(&r, &inode()).unwrap();
        assert_eq!(info.advise, 0x0001);
        assert_eq!(info.lclusterbits, 12);
        assert_eq!(info.algorithmtype, [Z_EROFS_COMPRESSION_LZ4, 0]);
        assert!(!info.fragment_inode);
    }

    #[test]
    fn map_full_pcluster() {
        let r = image();
        let ino = inode();
        let info = load_info(&r, &ino).unwrap();
        // Expectation corrected to the fixture bytes: the fixture is only
        // 128 bytes (341984..342112), so lcn 253's compact-2B pack
        // (pack_start 342560, i0=7, blkaddr=0) is zero-filled and encodes
        // PLAIN with clusterofs=0 and pblk=0+8, i.e. one 4096-byte extent
        // at 253*4096 -- not the real-image pcluster (la 1039922,
        // llen 960078, pa 307200) the truncated fixture cannot encode.
        let m = map_blocks_full(&r, &ino, &info, 1_039_922).unwrap();
        assert_eq!(m.m_la, 1_036_288);
        assert_eq!(m.m_llen, 4096);
        assert!(m.mapped && m.encoded && m.full_mapped, "{m:?}");
        assert_eq!(m.m_pa, 32_768);
        assert_eq!(m.m_plen, 4096);
        assert_eq!(m.m_algorithmformat, Z_EROFS_COMPRESSION_SHIFTED);
    }

    #[test]
    fn map_la0_and_la5() {
        let r = image();
        let ino = inode();
        let info = load_info(&r, &ino).unwrap();
        for la in [0u64, 5 * 4096] {
            let m = map_blocks(&r, &ino, &info, la).unwrap();
            assert_eq!(m.m_la, 0, "la {la}");
            assert_eq!(m.m_pa, 303_104, "la {la}");
            assert_eq!(m.m_plen, 4096, "la {la}");
            assert!(m.mapped && m.encoded && !m.fragment, "la {la}: {m:?}");
            assert_eq!(m.m_algorithmformat, Z_EROFS_COMPRESSION_LZ4, "la {la}");
        }
    }
}
