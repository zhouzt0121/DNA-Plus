//! EROFS reader: superblock validation, inode/data mapping for all
//! datalayouts, directories, xattrs and symlinks. Never loads the whole
//! image; all reads are positional via `FileExt::read_at`.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::os::unix::fs::FileExt;
#[cfg(windows)]
use std::os::windows::fs::FileExt;

use crate::erofs::{
    align4, crc32c, ComprCfg, DirEntry, Dirent, SuperBlock, XattrEntry, XattrIbodyHeader,
    XattrLongPrefix, EROFS_SUPER_OFFSET, SB_CHKSUM,
};
use crate::{DnaError, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inode {
    pub nid: u64,
    pub offset: u64,
    pub inode_size: usize,
    pub format: u8,
    pub mode: u16,
    pub nlink: u16,
    pub size: u64,
    pub uid: u32,
    pub gid: u32,
    pub mtime: u64,
    pub mtime_nsec: u64,
    pub xattr_icount: u16,
    pub datalayout: u8,
    pub compressed_blocks: u32,
    pub raw_blkaddr: u32,
    pub chunk_info: u32,
    pub rdev: u16,
}

impl Inode {
    pub fn is_dir(&self) -> bool {
        self.mode & 0o170000 == 0o040000
    }
    pub fn is_reg(&self) -> bool {
        self.mode & 0o170000 == 0o100000
    }
    pub fn is_symlink(&self) -> bool {
        self.mode & 0o170000 == 0o120000
    }
    /// Size of the inline xattr ibody area (0 when none).
    /// erofs: sizeof(erofs_xattr_ibody_header) (12) + (i_xattr_icount - 1) * 4.
    pub fn xattr_ibody_size(&self) -> usize {
        if self.xattr_icount == 0 {
            0
        } else {
            12 + (self.xattr_icount as usize - 1) * 4
        }
    }
    /// Offset where inline tail / chunk indexes / map header start.
    pub fn tail_offset(&self) -> u64 {
        self.offset + self.inode_size as u64 + self.xattr_ibody_size() as u64
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Map {
    pub m_la: u64,
    pub m_llen: u64,
    pub m_pa: u64,
    pub m_plen: u64,
    pub m_algorithm: u8,
    pub partial_ref: bool,
    pub encoded: bool,
    pub fragment: bool,
    pub hole: bool,
    pub interlaced: bool,
    /// Logical start / length of the containing pcluster.
    pub pcluster_la: u64,
    pub pcluster_llen: u64,
    pub clusterofs: u64,
    pub lcluster_size: u64,
}


pub struct ErofsReader {
    file: File,
    #[allow(dead_code)]
    path: PathBuf,
    sb: SuperBlock,
    compr_cfgs: Vec<ComprCfg>,
}

impl ErofsReader {
    pub fn open(path: &Path) -> Result<Self> {
        let file = File::open(path).map_err(DnaError::Io)?;
        let mut head = vec![0u8; 8192];
        let n = read_up_to(&file, 0, &mut head)?;
        if n < EROFS_SUPER_OFFSET + 128 {
            return Err(DnaError::format("erofs: image too small for superblock"));
        }
        let sb = SuperBlock::parse(&head[EROFS_SUPER_OFFSET..])?;
        if !(9..=16).contains(&sb.blkszbits) {
            return Err(DnaError::format(format!(
                "erofs: invalid blkszbits {}",
                sb.blkszbits
            )));
        }
        let blksz = sb.block_size() as usize;
        if !(512..=65536).contains(&blksz) {
            return Err(DnaError::format(format!(
                "erofs: invalid block size {blksz}"
            )));
        }
        if sb.has_sb_chksum() {
            let mut block = vec![0u8; blksz];
            let got = read_up_to(&file, 0, &mut block)?;
            if got < blksz {
                block.resize(got, 0);
            }
            if block.len() < EROFS_SUPER_OFFSET + 128 {
                return Err(DnaError::format("erofs: truncated superblock block"));
            }
            let slice = &mut block[EROFS_SUPER_OFFSET..];
            slice[4..8].copy_from_slice(&0u32.to_le_bytes());
            let crc = crc32c(!0, slice);
            if crc != sb.checksum {
                return Err(DnaError::format(format!(
                    "erofs: superblock checksum mismatch: saved {:#010x} calculated {crc:#010x}",
                    sb.checksum
                )));
            }
            let _ = SB_CHKSUM;
        }
        let mut compr_cfgs = Vec::new();
        if sb.has_compr_cfgs() {
            let off = (EROFS_SUPER_OFFSET + 128) as u64;
            if let Ok(bytes) = read_exact_vec(&file, off, 4 * ComprCfg::SIZE) {
                for i in 0..4 {
                    let s = i * ComprCfg::SIZE;
                    if let Ok(cfg) = ComprCfg::parse(&bytes[s..s + ComprCfg::SIZE]) {
                        compr_cfgs.push(cfg);
                    }
                }
            }
        }
        Ok(ErofsReader {
            file,
            path: path.to_path_buf(),
            sb,
            compr_cfgs,
        })
    }

    pub fn superblock(&self) -> &SuperBlock {
        &self.sb
    }
    pub fn block_size(&self) -> u32 {
        self.sb.block_size()
    }
    pub fn blkszbits(&self) -> u32 {
        self.sb.blkszbits as u32
    }
    pub fn root_nid(&self) -> u64 {
        self.sb.root_nid as u64
    }
    pub fn packed_nid(&self) -> u64 {
        self.sb.packed_nid as u64
    }
    pub fn is_packed_inode(&self, nid: u64) -> bool {
        self.sb.packed_nid > 0 && nid == self.sb.packed_nid as u64
    }
    pub fn lzma_dict_size(&self) -> usize {
        for c in &self.compr_cfgs {
            if c.algorithmtype == crate::erofs::COMPR_ALG_LZMA as u16 {
                return c.lzma_dict_size();
            }
        }
        8 * 1024 * 1024
    }

    fn meta_offset(&self) -> u64 {
        (self.sb.meta_blkaddr as u64) << self.blkszbits()
    }
    fn inode_offset(&self, nid: u64) -> u64 {
        self.meta_offset() + (nid << 5)
    }
    fn inode_offset_checked(&self, nid: u64) -> Result<u64> {
        let rel = nid
            .checked_mul(32)
            .ok_or_else(|| DnaError::format(format!("erofs: nid {nid} overflow")))?;
        self.meta_offset()
            .checked_add(rel)
            .ok_or_else(|| DnaError::format(format!("erofs: nid {nid} offset overflow")))
    }

    pub fn read_inode(&self, nid: u64) -> Result<Inode> {
        let off = self.inode_offset(nid);
        let mut buf = vec![0u8; 64];
        let n = read_up_to(&self.file, off, &mut buf)?;
        if n < 32 {
            return Err(DnaError::format(format!(
                "erofs: truncated inode nid {nid} at offset {off} (meta_blkaddr={} blkszbits={}): need at least 32 bytes, have {n}",
                self.sb.meta_blkaddr,
                self.sb.blkszbits
            )));
        }
        buf.resize(n.max(64), 0);
        // i_format is a u16 at offset 0 in both layouts: bit0 is the
        // version bit (1 = extended 64B, 0 = compact 32B), bits1..3
        // are the data layout. This is the sole discriminator; the
        // previous heuristic read byte 44 (i_nlink in extended
        // inodes) as the format, turning FLAT_INLINE (layout 2) with
        // nlink=1 into FLAT_PLAIN with raw_blkaddr=0xFFFFFFFF, hence
        // seeks to 0xFFFFFFFF<<12 = 17592186040320. Inode + xattrs +
        // inline tail may cross a block boundary; `buf` is one
        // positional range read from the image, never block-limited.
        let fmt16 = crate::erofs::rd_u16_pub(&buf, 0);
        let use_extended = fmt16 & 1 != 0;
        if use_extended {
            if n < 64 {
                return Err(DnaError::format(format!(
                    "erofs: truncated extended inode nid {nid} at offset {off} (i_format={fmt16:#06x}): need 64 bytes, have {n}"
                )));
            }
            let e = crate::erofs::InodeExtended::parse(&buf)?;
            let fmt = e.format;
            let layout = crate::erofs::inode_datalayout(fmt);
            let is_special = matches!(e.mode & 0o170000, 0o020000 | 0o060000);
            Ok(Inode {
                nid,
                offset: off,
                inode_size: 64,
                format: fmt,
                mode: e.mode,
                nlink: e.nlink,
                size: e.size(),
                uid: e.uid,
                gid: e.gid,
                mtime: e.mtime,
                mtime_nsec: e.mtime_nsec,
                xattr_icount: e.xattr_icount,
                datalayout: layout,
                compressed_blocks: e.compressed_blocks,
                raw_blkaddr: e.compressed_blocks,
                chunk_info: e.compressed_blocks,
                rdev: if is_special { e.compressed_blocks as u16 } else { 0 },
            })
        } else {
            let c = crate::erofs::InodeCompact::parse(&buf)?;
            let layout = crate::erofs::inode_datalayout(c.format);
            let is_special = matches!(c.mode & 0o170000, 0o020000 | 0o060000);
            Ok(Inode {
                nid,
                offset: off,
                inode_size: 32,
                format: c.format,
                mode: c.mode,
                nlink: c.nlink,
                size: c.size(),
                uid: c.uid,
                gid: c.gid,
                mtime: c.mtime as u64,
                mtime_nsec: c.mtime_nsec as u64,
                xattr_icount: c.xattr_icount,
                datalayout: layout,
                compressed_blocks: c.compressed_blocks,
                raw_blkaddr: c.compressed_blocks,
                chunk_info: c.compressed_blocks,
                rdev: if is_special { c.compressed_blocks as u16 } else { 0 },
            })
        }
    }

    // ------------------------------------------------------------------
    // Chunk-based helpers
    // ------------------------------------------------------------------

    fn chunk_params(&self, inode: &Inode) -> (u64, bool, usize) {
        let info = inode.chunk_info as u64;
        let interlaced = info & 0x1 != 0;
        let delta = ((info >> 2) & 0x1F) as u32;
        let chunkbits = self.blkszbits().saturating_sub(delta);
        let chunk_size = 1u64 << chunkbits.max(1);
        let entry_size = if interlaced { 8usize } else { 4usize };
        (chunk_size, interlaced, entry_size)
    }

    fn chunk_blkaddr(&self, inode: &Inode, chunk_idx: u64) -> Result<u32> {
        let (_, _, entry_size) = self.chunk_params(inode);
        let off = inode.tail_offset() + chunk_idx * entry_size as u64;
        let bytes = read_exact_vec(&self.file, off, entry_size)?;
        let blk = crate::erofs::rd_u32_pub(&bytes, 0);
        Ok(blk)
    }

    // ------------------------------------------------------------------
    // Compressed-index loading
    // ------------------------------------------------------------------

    fn z_inode(&self, inode: &Inode) -> crate::erofs::zmap::ZInode {
        crate::erofs::zmap::ZInode {
            nid: inode.nid,
            inode_pos: inode.offset,
            inode_isize: inode.inode_size as u32,
            xattr_isize: inode.xattr_ibody_size() as u32,
            datalayout: inode.datalayout,
            size: inode.size,
            blkszbits: self.blkszbits(),
            sb_feature_incompat: self.sb.feature_incompat,
            sb_packed_nid: self.packed_nid(),
        }
    }

    fn z_map(
        &self,
        inode: &Inode,
        info: &crate::erofs::zmap::ZInfo,
        logical_offset: u64,
    ) -> Result<crate::erofs::zmap::ZMap> {
        let zinode = self.z_inode(inode);
        crate::erofs::zmap::map_blocks_full(self, &zinode, info, logical_offset)
    }

    // ------------------------------------------------------------------
    // map_blocks
    // ------------------------------------------------------------------

    pub fn map_blocks(&self, inode: &Inode, logical_offset: u64) -> Result<Map> {
        let blksz = self.block_size() as u64;
        match inode.datalayout {
            crate::erofs::FLAT_PLAIN => {
                let la = logical_offset & !(blksz - 1);
                Ok(Map {
                    m_la: la,
                    m_llen: blksz,
                    m_pa: ((inode.raw_blkaddr as u64) << self.blkszbits()) + la,
                    m_plen: blksz,
                    m_algorithm: crate::erofs::COMPR_ALG_NONE,
                    partial_ref: false,
                    encoded: false,
                    fragment: false,
                    hole: false,
                    interlaced: false,
                    pcluster_la: la,
                    pcluster_llen: blksz,
                    clusterofs: 0,
                    lcluster_size: blksz,
                })
            }
            crate::erofs::FLAT_INLINE => {
                // First (size/blksz) full blocks are contiguous at
                // raw_blkaddr; the tail (size%blksz bytes, or the
                // whole file when size<blksz and raw_blkaddr is
                // EROFS_NULL_ADDR) is inline after inode+xattrs and
                // may cross a meta block boundary. A mapping must
                // never span the plain/inline boundary.
                let full = (inode.size / blksz) * blksz;
                if logical_offset < full {
                    let la = logical_offset & !(blksz - 1);
                    let llen = blksz.min(full - la);
                    Ok(Map {
                        m_la: la,
                        m_llen: llen,
                        m_pa: ((inode.raw_blkaddr as u64) << self.blkszbits()) + la,
                        m_plen: llen,
                        m_algorithm: crate::erofs::COMPR_ALG_NONE,
                        partial_ref: false,
                        encoded: false,
                        fragment: false,
                        hole: false,
                        interlaced: false,
                        pcluster_la: la,
                        pcluster_llen: llen,
                        clusterofs: 0,
                        lcluster_size: blksz,
                    })
                } else {
                    let remaining = inode.size.saturating_sub(logical_offset);
                    Ok(Map {
                        m_la: logical_offset,
                        m_llen: remaining,
                        m_pa: inode.tail_offset() + (logical_offset - full),
                        m_plen: remaining,
                        m_algorithm: crate::erofs::COMPR_ALG_NONE,
                        partial_ref: false,
                        encoded: false,
                        fragment: false,
                        hole: false,
                        interlaced: false,
                        pcluster_la: logical_offset,
                        pcluster_llen: remaining,
                        clusterofs: 0,
                        lcluster_size: blksz,
                    })
                }
            }
            crate::erofs::CHUNK_BASED => {
                let (chunk_size, _, _) = self.chunk_params(inode);
                let idx = if chunk_size == 0 { 0 } else { logical_offset / chunk_size };
                let blk = self.chunk_blkaddr(inode, idx)?;
                let hole = blk == crate::erofs::EROFS_NULL_ADDR;
                Ok(Map {
                    m_la: idx * chunk_size,
                    m_llen: chunk_size,
                    m_pa: if hole { 0 } else { (blk as u64) << self.blkszbits() },
                    m_plen: chunk_size,
                    m_algorithm: crate::erofs::COMPR_ALG_NONE,
                    partial_ref: false,
                    encoded: false,
                    fragment: false,
                    hole,
                    interlaced: false,
                    pcluster_la: idx * chunk_size,
                    pcluster_llen: chunk_size,
                    clusterofs: 0,
                    lcluster_size: chunk_size,
                })
            }
            crate::erofs::COMPRESSED_FULL | crate::erofs::COMPRESSED_COMPACT => {
                self.map_compressed(inode, logical_offset)
            }
            other => Err(DnaError::unsupported(format!(
                "erofs: unknown datalayout {other}"
            ))),
        }
    }

    fn map_compressed(&self, inode: &Inode, logical_offset: u64) -> Result<Map> {
        let zinode = self.z_inode(inode);
        let info = crate::erofs::zmap::load_info(self, &zinode)?;
        let m = crate::erofs::zmap::map_blocks(self, &zinode, &info, logical_offset)?;
        let lcluster_size = if info.lclusterbits == 0 {
            self.block_size() as u64
        } else {
            1u64 << info.lclusterbits
        };
        Ok(Map {
            m_la: m.m_la,
            m_llen: m.m_llen,
            m_pa: m.m_pa,
            m_plen: m.m_plen,
            m_algorithm: m.m_algorithmformat,
            partial_ref: m.partial_ref,
            encoded: m.encoded,
            fragment: m.fragment,
            hole: !m.mapped,
            interlaced: m.m_algorithmformat == crate::erofs::zmap::Z_EROFS_COMPRESSION_INTERLACED,
            pcluster_la: m.m_la,
            pcluster_llen: m.m_llen,
            clusterofs: logical_offset.saturating_sub(m.m_la),
            lcluster_size,
        })
    }

    // ------------------------------------------------------------------
    // Reading file data
    // ------------------------------------------------------------------

    pub fn read_file_to<W: Write>(&self, inode: &Inode, w: &mut W) -> Result<()> {
        if inode.size == 0 {
            return Ok(());
        }
        match inode.datalayout {
            crate::erofs::COMPRESSED_FULL | crate::erofs::COMPRESSED_COMPACT => {
                self.read_compressed_to(inode, w)
            }
            crate::erofs::CHUNK_BASED => {
                let (chunk_size, _, _) = self.chunk_params(inode);
                let mut pos = 0u64;
                while pos < inode.size {
                    let map = self.map_blocks(inode, pos)?;
                    let want = (chunk_size).min(inode.size - pos) as usize;
                    if map.hole {
                        write_zeros(w, want)?;
                    } else {
                        let within = (pos - map.m_la) as usize;
                        let data = read_exact_vec(&self.file, map.m_pa + within as u64, want)?;
                        w.write_all(&data).map_err(DnaError::Io)?;
                    }
                    pos += chunk_size;
                }
                Ok(())
            }
            crate::erofs::FLAT_INLINE => {
                // Assemble plain full blocks + inline tail segment
                // by segment (see map_blocks); reading the whole
                // size from tail_offset is wrong for size>=blksz.
                let mut pos = 0u64;
                while pos < inode.size {
                    let map = self.map_blocks(inode, pos)?;
                    if map.m_llen == 0 {
                        break;
                    }
                    let within = pos - map.m_la;
                    let take = (map.m_llen - within).min(inode.size - pos) as usize;
                    let data = read_exact_vec(
                        &self.file,
                        map.m_pa + within,
                        take,
                    )
                    .map_err(|e| {
                        DnaError::format(format!(
                            "{e} (nid {} size {} pos {pos} pa {})",
                            inode.nid, inode.size, map.m_pa + within
                        ))
                    })?;
                    if data.len() < take {
                        return Err(DnaError::format(format!(
                            "erofs: short FLAT_INLINE read nid {} at offset {} (pa {}): wanted {take} bytes, got {}",
                            inode.nid,
                            pos,
                            map.m_pa + within,
                            data.len()
                        )));
                    }
                    w.write_all(&data).map_err(DnaError::Io)?;
                    pos += take as u64;
                }
                Ok(())
            }
            crate::erofs::FLAT_PLAIN => {
                let start = (inode.raw_blkaddr as u64) << self.blkszbits();
                // Stream in block-sized pieces.
                let mut remaining = inode.size;
                let mut off = start;
                while remaining > 0 {
                    let take = remaining.min(self.block_size() as u64) as usize;
                    let data = read_exact_vec(&self.file, off, take)?;
                    w.write_all(&data).map_err(DnaError::Io)?;
                    remaining -= take as u64;
                    off += take as u64;
                }
                Ok(())
            }
            other => Err(DnaError::unsupported(format!(
                "erofs: unknown datalayout {other}"
            ))),
        }
    }

    fn read_compressed_to<W: Write>(&self, inode: &Inode, w: &mut W) -> Result<()> {
        use crate::erofs::zmap;
        if inode.nid != 0 && self.is_packed_inode(inode.nid) && inode.size > 0 {
            // A fragment must not exist in the packed inode itself;
            // packed inode is normally plain/inline/chunk, but if it
            // were compressed, zmap below would report fragment and
            // we must not recurse into ourselves for fragments.
            let zinode0 = self.z_inode(inode);
            if let Ok(info0) = zmap::load_info(self, &zinode0) {
                if let Ok(m0) = zmap::map_blocks(self, &zinode0, &info0, 0) {
                    if m0.fragment {
                        return Err(DnaError::format(
                            "erofs: fragment should not exist in the packed inode",
                        ));
                    }
                }
            }
        }
        let zinode = self.z_inode(inode);
        let info = zmap::load_info(self, &zinode)?;
        let blksz = self.block_size() as u64;
        let zero_padding = self.sb.feature_incompat & 0x1 != 0;
        let mut pos = 0u64;
        let mut cache_key: Option<(u64, u64)> = None;
        let mut cache: Vec<u8> = Vec::new();
        let mut packed_data: Option<Vec<u8>> = None;
        while pos < inode.size {
            let m = self.z_map(inode, &info, pos)?;
            if m.m_llen == 0 {
                return Err(DnaError::format(format!(
                    "erofs: zero-length compressed map at {pos} nid {}",
                    inode.nid
                )));
            }
            let skip = pos.saturating_sub(m.m_la);
            let avail = m.m_llen.saturating_sub(skip);
            let take = avail.min(inode.size - pos) as usize;
            if take == 0 {
                break;
            }
            if m.fragment {
                if self.is_packed_inode(inode.nid) {
                    return Err(DnaError::format(
                        "erofs: fragment should not exist in the packed inode",
                    ));
                }
                if packed_data.is_none() {
                    let pnid = self.packed_nid();
                    if pnid == 0 {
                        return Err(DnaError::format("erofs: fragment without packed inode"));
                    }
                    let pino = self.read_inode(pnid)?;
                    packed_data = Some(self.read_all(&pino)?);
                }
                let packed = packed_data.as_ref().unwrap();
                let off = (info.fragment_off + skip) as usize;
                if off >= packed.len() {
                    write_zeros(w, take)?;
                } else {
                    let end = (off + take).min(packed.len());
                    w.write_all(&packed[off..end]).map_err(DnaError::Io)?;
                    if end - off < take {
                        write_zeros(w, take - (end - off))?;
                    }
                }
            } else if !m.mapped {
                write_zeros(w, take)?;
            } else {
                let key = (m.m_pa, m.m_la);
                if cache_key != Some(key) {
                    let plen = m.m_plen as usize;
                    let mut input = if plen == 0 {
                        Vec::new()
                    } else {
                        read_exact_vec(&self.file, m.m_pa, plen)?
                    };
                    // Tolerate short/truncated reads padded by read_exact_vec.
                    if input.len() < plen {
                        input.resize(plen, 0);
                    }
                    let alg = m.m_algorithmformat;
                    let out_len = m.m_llen as usize;
                    if alg == zmap::Z_EROFS_COMPRESSION_SHIFTED {
                        input.truncate(out_len);
                        cache = input;
                    } else if alg == zmap::Z_EROFS_COMPRESSION_INTERLACED {
                        if m.m_plen != blksz && !(m.m_plen > 0 && m.m_plen % blksz == 0) {
                            // Reference requires inputsize == blksiz for
                            // the single-block case; still handle the
                            // general block-wise rotation below.
                        }
                        if out_len > input.len() && !input.is_empty() {
                            // decodedlength may be < inputsize; rotation
                            // is within a whole block.
                        }
                        let mut out = vec![0u8; out_len];
                        // interlaced_offset = blkoff(m_la); decodedskip = 0
                        // for the full-pcluster decode cached here.
                        let blkoff = (m.m_la % blksz) as usize;
                        let mut done = 0usize;
                        while done < out_len {
                            let block_start = done / blksz as usize * blksz as usize;
                            let in_block_off = if block_start == 0 { blkoff } else { 0 };
                            let count = (out_len - done).min(blksz as usize);
                            let skip_in_block = (in_block_off + (done - block_start))
                                % blksz as usize;
                            let rightpart = (blksz as usize - skip_in_block).min(count);
                            let src = block_start + skip_in_block;
                            if src + rightpart <= input.len() {
                                out[done..done + rightpart]
                                    .copy_from_slice(&input[src..src + rightpart]);
                            }
                            let rest = count - rightpart;
                            if rest > 0 {
                                let src2 = block_start;
                                if src2 + rest <= input.len() {
                                    out[done + rightpart..done + count]
                                        .copy_from_slice(&input[src2..src2 + rest]);
                                }
                            }
                            done += count;
                        }
                        cache = out;
                    } else {
                        let mut inp: &[u8] = &input;
                        if zero_padding {
                            if let Some(first) = inp.iter().position(|&b| b != 0) {
                                inp = &inp[first..];
                            } else if !inp.is_empty() {
                                inp = &[];
                            }
                        }
                        // map_blocks_full reports the whole pcluster output,
                        // so only a partial reference needs the tail-tolerant
                        // decoder path.
                        let partial = m.partial_ref;
                        cache = crate::erofs::decompress::decompress_with_dict(
                            alg,
                            inp,
                            out_len,
                            partial,
                            self.lzma_dict_size(),
                        )?;
                    }
                    cache_key = Some(key);
                }
                let s = skip as usize;
                if s >= cache.len() {
                    if s == 0 && cache.is_empty() {
                        write_zeros(w, take)?;
                    } else {
                        return Err(DnaError::format(
                            "erofs: decompressed pcluster shorter than expected",
                        ));
                    }
                } else {
                    let end = (s + take).min(cache.len());
                    w.write_all(&cache[s..end]).map_err(DnaError::Io)?;
                    if end - s < take {
                        write_zeros(w, take - (end - s))?;
                    }
                }
            }
            pos = m.m_la + m.m_llen;
            if pos <= skip + (m.m_la) && m.m_llen == 0 {
                break;
            }
        }
        Ok(())
    }

    pub fn read_all(&self, inode: &Inode) -> Result<Vec<u8>> {
        let mut v = Vec::with_capacity(inode.size.min(1 << 26) as usize);
        self.read_file_to(inode, &mut v)?;
        Ok(v)
    }

    pub fn read_symlink(&self, inode: &Inode) -> Result<String> {
        let data = self.read_all(inode)?;
        Ok(String::from_utf8_lossy(&data).into_owned())
    }

    // ------------------------------------------------------------------
    // Directories
    // ------------------------------------------------------------------

    pub fn read_dir(&self, inode: &Inode) -> Result<Vec<DirEntry>> {
        let data = self.read_all(inode)?;
        let dir_block_size = if self.sb.dirblkbits != 0 {
            1usize << self.sb.dirblkbits
        } else {
            self.block_size() as usize
        };
        let mut out = Vec::new();
        for block in data.chunks(dir_block_size) {
            if block.len() < 12 {
                continue;
            }
            let first_nameoff = crate::erofs::rd_u16_pub(block, 8) as usize;
            if first_nameoff == 0 {
                continue;
            }
            let count = first_nameoff / 12;
            for i in 0..count {
                let off = i * 12;
                if off + 12 > block.len() {
                    break;
                }
                let de = Dirent::parse(&block[off..off + 12])?;
                let name_start = de.nameoff as usize;
                if name_start >= block.len() {
                    continue;
                }
                let name_end = if i + 1 < count {
                    let noff = (i + 1) * 12;
                    if noff + 12 <= block.len() {
                        let nxt = crate::erofs::rd_u16_pub(block, noff + 8) as usize;
                        if nxt > name_start && nxt <= block.len() {
                            nxt
                        } else {
                            block.len()
                        }
                    } else {
                        block.len()
                    }
                } else {
                    // Last name in a block is padded with NUL bytes to
                    // the end of the block; it ends at the first NUL
                    // (strnlen(name, maxsize - nameoff)), not at the
                    // block length. The last block may be shorter
                    // than the dir block size, so bound by block.len().
                    match block[name_start..].iter().position(|&b| b == 0) {
                        Some(p) => name_start + p,
                        None => block.len(),
                    }
                };
                let name_end = name_end.min(block.len());
                let name_bytes = &block[name_start..name_end];
                // Never include a NUL in a name (also bounds non-last
                // entries whose next nameoff is bogus).
                let name_bytes = match name_bytes.iter().position(|&b| b == 0) {
                    Some(p) => &name_bytes[..p],
                    None => name_bytes,
                };
                let name = String::from_utf8_lossy(name_bytes).into_owned();
                if name == "." || name == ".." || name.is_empty() {
                    continue;
                }
                out.push(DirEntry {
                    nid: de.nid,
                    name,
                    file_type: de.file_type,
                });
            }
        }
        Ok(out)
    }

    // ------------------------------------------------------------------
    // Xattrs
    // ------------------------------------------------------------------

    fn long_prefixes(&self) -> Vec<XattrLongPrefix> {
        if self.sb.xattr_prefix_count == 0 {
            return Vec::new();
        }
        let base = self.sb.xattr_prefix_start as u64 * 4;
        let mut buf = vec![0u8; 8192];
        let n = match read_up_to(&self.file, base, &mut buf) {
            Ok(n) => n,
            Err(_) => return Vec::new(),
        };
        buf.truncate(n);
        let mut out = Vec::new();
        let mut pos = 0usize;
        for _ in 0..self.sb.xattr_prefix_count {
            if pos + 3 > buf.len() {
                break;
            }
            match XattrLongPrefix::parse(&buf[pos..]) {
                Ok(p) => {
                    let adv = p.total_size().max(3);
                    out.push(p);
                    pos += adv;
                }
                Err(_) => break,
            }
        }
        out
    }

    fn resolve_xattr_name(
        &self,
        entry: &XattrEntry,
        prefixes: &[XattrLongPrefix],
    ) -> String {
        let name = String::from_utf8_lossy(&entry.name).into_owned();
        if entry.name_index & crate::erofs::XATTR_NAME_INDEX_LONG_PREFIX_FLAG != 0 {
            let idx = (entry.name_index & 0x7F) as usize;
            if let Some(p) = prefixes.get(idx) {
                return format!("{}{}", p.full_prefix(), name);
            }
            return name;
        }
        match crate::erofs::xattr_name_prefix(entry.name_index) {
            Some(prefix) => {
                if entry.name_index == crate::erofs::XATTR_NAME_INDEX_POSIX_ACL_ACCESS
                    || entry.name_index == crate::erofs::XATTR_NAME_INDEX_POSIX_ACL_DEFAULT
                {
                    // These prefixes are the complete names.
                    if name.is_empty() {
                        prefix.to_string()
                    } else {
                        format!("{prefix}{name}")
                    }
                } else {
                    format!("{prefix}{name}")
                }
            }
            None => name,
        }
    }

    fn parse_xattr_entry_at(&self, off: u64) -> Result<XattrEntry> {
        let hdr = read_exact_vec(&self.file, off, 4)?;
        if hdr.len() < 4 {
            return Err(DnaError::format(format!(
                "erofs: short xattr entry header at offset {off}"
            )));
        }
        let name_len = hdr[0] as usize;
        let value_len = crate::erofs::rd_u16_pub(&hdr, 2) as usize;
        let body = read_exact_vec(&self.file, off, 4 + name_len + value_len)?;
        if body.len() < 4 + name_len + value_len {
            return Err(DnaError::format(format!(
                "erofs: truncated xattr entry at offset {off}: need {} bytes, have {}",
                4 + name_len + value_len,
                body.len()
            )));
        }
        XattrEntry::parse(&body)
    }

    pub fn xattrs(&self, inode: &Inode) -> Result<Vec<(String, Vec<u8>)>> {
        let mut out = Vec::new();
        if inode.xattr_icount == 0 {
            return Ok(out);
        }
        let prefixes = self.long_prefixes();
        let ibody_size = inode.xattr_ibody_size();
        let ibody_off = inode.offset + inode.inode_size as u64;
        let ibody = read_exact_vec(&self.file, ibody_off, ibody_size)?;
        if ibody.len() < 12 {
            return Ok(out);
        }
        let header = XattrIbodyHeader::parse(&ibody)?;
        let shared_count = header.shared_count as usize;
        let mut pos = 12usize;
        // Shared xattr ids.
        let xattr_block_off = (self.sb.xattr_blkaddr as u64) << self.blkszbits();
        for i in 0..shared_count {
            let id_off = pos + i * 4;
            if id_off + 4 > ibody.len() {
                break;
            }
            // Shared xattr id is in 4-byte units from xattr_blkaddr.
            let rel = crate::erofs::rd_u32_pub(&ibody, id_off) as u64 * 4;
            {
                if let Ok(entry) = self.parse_xattr_entry_at(xattr_block_off + rel) {
                    let name = self.resolve_xattr_name(&entry, &prefixes);
                    out.push((name, entry.value.clone()));
                }
            }
        }
        pos += shared_count * 4;
        // Inline entries, 4-byte aligned.
        while pos + 4 <= ibody.len() {
            let name_len = ibody[pos] as usize;
            let value_len = crate::erofs::rd_u16_pub(&ibody, pos + 2) as usize;
            let total = 4 + name_len + value_len;
            if pos + total > ibody.len() {
                break;
            }
            if let Ok(entry) = XattrEntry::parse(&ibody[pos..pos + total]) {
                if !(entry.name_len == 0 && entry.value_len == 0 && entry.name_index == 0) {
                    let name = self.resolve_xattr_name(&entry, &prefixes);
                    out.push((name, entry.value.clone()));
                }
            }
            pos += align4(total);
        }
        Ok(out)
    }

    /// Strict xattr parser used by the validator: every structural
    /// inconsistency (truncated ibody, bad header, shared id out of
    /// range, entry overflowing the ibody, non-ASCII attribute name)
    /// is an error instead of being silently skipped.
    pub fn xattrs_strict(&self, inode: &Inode) -> Result<Vec<(String, Vec<u8>)>> {
        let mut out = Vec::new();
        if inode.xattr_icount == 0 {
            return Ok(out);
        }
        let ibody_size = inode.xattr_ibody_size();
        if ibody_size < 12 {
            return Err(DnaError::format(format!(
                "erofs: invalid xattr_icount {} nid {}",
                inode.xattr_icount, inode.nid
            )));
        }
        let ibody_off = inode.offset + inode.inode_size as u64;
        let ibody = read_exact_vec(&self.file, ibody_off, ibody_size)?;
        if ibody.len() != ibody_size {
            return Err(DnaError::format(format!(
                "erofs: truncated xattr ibody nid {} at offset {ibody_off}: wanted {ibody_size} bytes, got {}",
                inode.nid,
                ibody.len()
            )));
        }
        let header = XattrIbodyHeader::parse(&ibody).map_err(|e| {
            DnaError::format(format!(
                "erofs: bad xattr ibody header nid {}: {e}",
                inode.nid
            ))
        })?;
        let prefixes = self.long_prefixes();
        let shared_count = header.shared_count as usize;
        let mut pos = 12usize;
        let xattr_block_off = (self.sb.xattr_blkaddr as u64) << self.blkszbits();
        for i in 0..shared_count {
            let id_off = pos + i * 4;
            if id_off + 4 > ibody.len() {
                return Err(DnaError::format(format!(
                    "erofs: xattr shared id {i}/{shared_count} out of ibody (nid {}, ibody {ibody_size} bytes)",
                    inode.nid
                )));
            }
            let rel = crate::erofs::rd_u32_pub(&ibody, id_off) as u64 * 4;
            let entry = self
                .parse_xattr_entry_at(xattr_block_off + rel)
                .map_err(|e| {
                    DnaError::format(format!(
                        "erofs: shared xattr {i} (id {rel}) nid {}: {e}",
                        inode.nid
                    ))
                })?;
            let name = self.resolve_xattr_name(&entry, &prefixes);
            if !valid_xattr_name(&name) {
                return Err(DnaError::format(format!(
                    "erofs: bad shared xattr name {name:?} (index {}) nid {}",
                    entry.name_index, inode.nid
                )));
            }
            out.push((name, entry.value.clone()));
        }
        pos += shared_count * 4;
        while pos + 4 <= ibody.len() {
            let name_len = ibody[pos] as usize;
            let value_len = crate::erofs::rd_u16_pub(&ibody, pos + 2) as usize;
            let index = ibody[pos + 1];
            if name_len == 0 && value_len == 0 && index == 0 {
                break;
            }
            let total = 4 + name_len + value_len;
            if pos + total > ibody.len() {
                return Err(DnaError::format(format!(
                    "erofs: xattr entry at ibody offset {pos} overflows ibody (nid {}, name_len {name_len} value_len {value_len}, ibody {ibody_size} bytes)",
                    inode.nid
                )));
            }
            let entry = XattrEntry::parse(&ibody[pos..pos + total]).map_err(|e| {
                DnaError::format(format!(
                    "erofs: xattr entry at ibody offset {pos} nid {}: {e}",
                    inode.nid
                ))
            })?;
            let name = self.resolve_xattr_name(&entry, &prefixes);
            if !valid_xattr_name(&name) {
                return Err(DnaError::format(format!(
                    "erofs: bad xattr name {name:?} (index {}) nid {}",
                    entry.name_index, inode.nid
                )));
            }
            out.push((name, entry.value.clone()));
            pos += align4(total);
        }
        if pos < ibody.len() && ibody[pos..].iter().any(|&b| b != 0) {
            return Err(DnaError::format(format!(
                "erofs: non-zero trailing bytes in xattr ibody nid {} (offset {pos}..{ibody_size})",
                inode.nid
            )));
        }
        Ok(out)
    }

    pub fn security(&self, inode: &Inode) -> (Option<String>, u64) {
        let mut label = None;
        let mut caps = 0u64;
        if let Ok(list) = self.xattrs(inode) {
            for (name, value) in &list {
                if name == "security.selinux" {
                    let s = String::from_utf8_lossy(value).trim_end_matches('\0').to_string();
                    if !s.is_empty() {
                        label = Some(s);
                    }
                } else if name == "security.capability" {
                    caps = crate::fsmeta::parse_capability(value);
                }
            }
        }
        (label, caps)
    }

    // ------------------------------------------------------------------
    // Image verification (`dna erofs-check`)
    // ------------------------------------------------------------------

    fn verify(&self, rep: &mut VerifyReport) -> Result<()> {
        let blksz = self.block_size() as u64;
        let meta = self.meta_offset();
        let sb_blocks = self.sb.blocks as u64;
        if sb_blocks.saturating_mul(blksz) > rep.image_len {
            rep.err(format!(
                "superblock blocks {} * block size {blksz} = {} exceeds image size {}",
                self.sb.blocks,
                sb_blocks.saturating_mul(blksz),
                rep.image_len
            ));
        }
        if meta >= rep.image_len {
            rep.err(format!(
                "meta_blkaddr {} (offset {meta}) beyond image size {}",
                self.sb.meta_blkaddr, rep.image_len
            ));
            return Ok(());
        }
        let root_nid = self.root_nid();
        match self.inode_offset_checked(root_nid) {
            Ok(off) if off + 32 > rep.image_len => {
                rep.err(format!(
                    "root nid {root_nid} out of bounds (offset {off}, image size {})",
                    rep.image_len
                ));
                return Ok(());
            }
            Err(e) => {
                rep.err(format!("root nid {root_nid}: {e}"));
                return Ok(());
            }
            _ => {}
        }
        let root = match self.read_inode(root_nid) {
            Ok(i) => i,
            Err(e) => {
                rep.err(format!("root inode nid {root_nid}: {e}"));
                return Ok(());
            }
        };
        if !root.is_dir() {
            rep.err(format!("root inode nid {root_nid} is not a directory"));
        }

        let mut seen: HashSet<u64> = HashSet::new();
        let mut stack: Vec<(String, u64)> = vec![("/".to_string(), root_nid)];
        while let Some((path, nid)) = stack.pop() {
            if !seen.insert(nid) {
                continue;
            }
            let inode = match self.read_inode(nid) {
                Ok(i) => i,
                Err(e) => {
                    rep.err(format!("{path}: inode nid {nid}: {e}"));
                    continue;
                }
            };
            // nid / inode bounds.
            if let Err(e) = self.inode_offset_checked(nid) {
                rep.err(format!("{path}: {e}"));
                continue;
            }
            let end = inode.tail_offset();
            if end > rep.image_len {
                rep.err(format!(
                    "{path}: inode nid {nid} ends at {end} beyond image size {}",
                    rep.image_len
                ));
                continue;
            }
            rep.inodes += 1;

            // Xattrs (strict).
            match self.xattrs_strict(&inode) {
                Ok(xs) => {
                    rep.xattrs += xs.len() as u64;
                    let mut has_label = false;
                    for (k, v) in &xs {
                        if k == "security.selinux" {
                            has_label = true;
                            let s = String::from_utf8_lossy(v);
                            let s = s.trim_end_matches('\0');
                            if s.is_empty() {
                                rep.err(format!(
                                    "{path}: empty security.selinux value (nid {nid})"
                                ));
                            }
                        }
                    }
                    if has_label {
                        rep.labeled += 1;
                    }
                }
                Err(e) => rep.err(format!("{path}: xattrs (nid {nid}): {e}")),
            }

            if inode.is_dir() {
                rep.dirs += 1;
                match self.read_dir(&inode) {
                    Ok(entries) => {
                        let mut prev: Option<String> = None;
                        let mut names: HashSet<String> = HashSet::new();
                        for e in &entries {
                            if let Some(p) = &prev {
                                if p.as_str() >= e.name.as_str() {
                                    rep.err(format!(
                                        "{path}: directory entries not sorted: '{p}' before '{}'",
                                        e.name
                                    ));
                                }
                            }
                            prev = Some(e.name.clone());
                            if !names.insert(e.name.clone()) {
                                rep.err(format!("{path}: duplicate dirent '{}'", e.name));
                            }
                            let child_ok = match self.inode_offset_checked(e.nid) {
                                Ok(off) => off + 32 <= rep.image_len,
                                Err(_) => false,
                            };
                            if !child_ok {
                                rep.err(format!(
                                    "{path}/{}: dirent nid {} out of bounds (image size {})",
                                    e.name, e.nid, rep.image_len
                                ));
                                continue;
                            }
                            match self.read_inode(e.nid) {
                                Ok(ci) => {
                                    let ft = file_type_of_mode(ci.mode);
                                    if ft != e.file_type {
                                        rep.err(format!(
                                            "{path}/{}: dirent file_type {} != inode mode type {} (nid {})",
                                            e.name, e.file_type, ft, e.nid
                                        ));
                                    }
                                }
                                Err(er) => {
                                    rep.err(format!(
                                        "{path}/{}: child inode nid {}: {er}",
                                        e.name, e.nid
                                    ));
                                }
                            }
                            stack.push((join_path(&path, &e.name), e.nid));
                        }
                    }
                    Err(e) => rep.err(format!("{path}: read_dir: {e}")),
                }
            } else if inode.is_symlink() {
                rep.symlinks += 1;
                match self.read_all(&inode) {
                    Ok(data) => {
                        if data.is_empty() {
                            rep.err(format!("{path}: empty symlink target (nid {nid})"));
                        }
                        if data.len() as u64 != inode.size {
                            rep.err(format!(
                                "{path}: symlink target length {} != inode size {} (nid {nid})",
                                data.len(),
                                inode.size
                            ));
                        }
                        if data.contains(&0) {
                            rep.err(format!("{path}: symlink target contains NUL (nid {nid})"));
                        }
                    }
                    Err(e) => rep.err(format!("{path}: symlink (nid {nid}): {e}")),
                }
            } else if inode.is_reg() {
                rep.regular_files += 1;
                match inode.datalayout {
                    crate::erofs::COMPRESSED_FULL | crate::erofs::COMPRESSED_COMPACT => {
                        rep.compressed_files += 1;
                        if let Err(e) = self.verify_compressed(&inode, rep) {
                            rep.err(format!(
                                "{path}: compressed file (nid {nid}, size {}): {e}",
                                inode.size
                            ));
                        }
                    }
                    crate::erofs::FLAT_PLAIN => {
                        if inode.size > 0 {
                            let start = (inode.raw_blkaddr as u64) << self.blkszbits();
                            if start.saturating_add(inode.size) > rep.image_len {
                                rep.err(format!(
                                    "{path}: plain data {}..{} beyond image size {}",
                                    start,
                                    start.saturating_add(inode.size),
                                    rep.image_len
                                ));
                            }
                        }
                        self.verify_plain_read(&inode, &path, rep);
                    }
                    crate::erofs::FLAT_INLINE | crate::erofs::CHUNK_BASED => {
                        self.verify_plain_read(&inode, &path, rep);
                    }
                    other => rep.err(format!(
                        "{path}: unknown datalayout {other} (nid {nid})"
                    )),
                }
            } else {
                rep.specials += 1;
            }
        }

        // Packed inode (fragments live there).
        let pnid = self.packed_nid();
        if pnid != 0 {
            match self.read_inode(pnid) {
                Ok(pi) => {
                    if let Err(e) = self.xattrs_strict(&pi) {
                        rep.err(format!("packed inode nid {pnid}: xattrs: {e}"));
                    }
                    if let Err(e) = self.read_all(&pi) {
                        rep.err(format!("packed inode nid {pnid}: data: {e}"));
                    }
                }
                Err(e) => rep.err(format!("packed inode nid {pnid}: {e}")),
            }
        }

        // security.selinux must be all-or-nothing across the tree.
        if rep.labeled > 0 && rep.labeled < rep.inodes {
            rep.err(format!(
                "security.selinux present on only {} of {} inodes",
                rep.labeled, rep.inodes
            ));
        }
        Ok(())
    }

    fn verify_plain_read(&self, inode: &Inode, path: &str, rep: &mut VerifyReport) {
        let mut sink = CountSink(0);
        match self.read_file_to(inode, &mut sink) {
            Ok(()) => {
                if sink.0 != inode.size {
                    rep.err(format!(
                        "{path}: read {} bytes, inode size {} (nid {})",
                        sink.0, inode.size, inode.nid
                    ));
                }
            }
            Err(e) => rep.err(format!("{path}: read (nid {}): {e}", inode.nid)),
        }
    }

    fn verify_compressed(&self, inode: &Inode, rep: &mut VerifyReport) -> Result<()> {
        use crate::erofs::zmap;
        let zinode = self.z_inode(inode);
        let info = zmap::load_info(self, &zinode)?;
        let zero_padding = self.sb.feature_incompat & 0x1 != 0;
        let mut packed: Option<Vec<u8>> = None;
        let mut pos = 0u64;
        while pos < inode.size {
            let m = zmap::map_blocks_full(self, &zinode, &info, pos)?;
            if m.m_la > pos {
                return Err(DnaError::format(format!(
                    "gap: extent starts at {} but logical offset is {pos}",
                    m.m_la
                )));
            }
            if m.m_llen == 0 {
                return Err(DnaError::format(format!("zero-length extent at {pos}")));
            }
            let end = (m.m_la + m.m_llen).min(inode.size);
            if end <= pos {
                return Err(DnaError::format(format!(
                    "extent [{}..{}) does not advance past {pos}",
                    m.m_la,
                    m.m_la + m.m_llen
                )));
            }
            rep.compressed_extents += 1;
            if m.fragment {
                if self.is_packed_inode(inode.nid) {
                    return Err(DnaError::format(
                        "fragment should not exist in the packed inode",
                    ));
                }
                let pnid = self.packed_nid();
                if pnid == 0 {
                    return Err(DnaError::format("fragment without packed inode"));
                }
                if packed.is_none() {
                    let pi = self.read_inode(pnid)?;
                    packed = Some(self.read_all(&pi)?);
                }
                let pk = packed.as_ref().unwrap();
                let off = info.fragment_off + (pos - m.m_la);
                let take = end - pos;
                if off.saturating_add(take) > pk.len() as u64 {
                    return Err(DnaError::format(format!(
                        "fragment range {off}..{} beyond packed inode size {}",
                        off.saturating_add(take),
                        pk.len()
                    )));
                }
            } else if !m.mapped {
                // hole: reads as zeros
            } else if m.m_algorithmformat == zmap::Z_EROFS_COMPRESSION_SHIFTED
                || m.m_algorithmformat == zmap::Z_EROFS_COMPRESSION_INTERLACED
            {
                if m.m_pa.saturating_add(m.m_plen) > rep.image_len {
                    return Err(DnaError::format(format!(
                        "plain extent {}..{} beyond image size {}",
                        m.m_pa,
                        m.m_pa.saturating_add(m.m_plen),
                        rep.image_len
                    )));
                }
                if m.m_llen > m.m_plen {
                    return Err(DnaError::format(format!(
                        "plain extent llen {} > plen {}",
                        m.m_llen, m.m_plen
                    )));
                }
            } else {
                if m.m_pa.saturating_add(m.m_plen) > rep.image_len {
                    return Err(DnaError::format(format!(
                        "pcluster {}..{} beyond image size {}",
                        m.m_pa,
                        m.m_pa.saturating_add(m.m_plen),
                        rep.image_len
                    )));
                }
                let plen = m.m_plen as usize;
                let input = if plen == 0 {
                    Vec::new()
                } else {
                    read_exact_vec(&self.file, m.m_pa, plen)?
                };
                if input.len() != plen {
                    return Err(DnaError::format(format!(
                        "short pcluster read at {}: wanted {plen} bytes, got {}",
                        m.m_pa,
                        input.len()
                    )));
                }
                let mut inp: &[u8] = &input;
                if zero_padding {
                    if let Some(first) = inp.iter().position(|&b| b != 0) {
                        inp = &inp[first..];
                    } else if !inp.is_empty() {
                        inp = &[];
                    }
                }
                let out_len = m.m_llen as usize;
                let out = crate::erofs::decompress::decompress_with_dict(
                    m.m_algorithmformat,
                    inp,
                    out_len,
                    m.partial_ref,
                    self.lzma_dict_size(),
                )?;
                if out.len() != out_len {
                    return Err(DnaError::format(format!(
                        "pcluster at {} (alg {}) decoded {} of {} bytes",
                        m.m_pa,
                        m.m_algorithmformat,
                        out.len(),
                        out_len
                    )));
                }
            }
            pos = end;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default)]
pub struct VerifyReport {
    pub image_len: u64,
    pub block_size: u32,
    pub blocks: u64,
    pub inodes: u64,
    pub regular_files: u64,
    pub compressed_files: u64,
    pub compressed_extents: u64,
    pub dirs: u64,
    pub symlinks: u64,
    pub specials: u64,
    pub xattrs: u64,
    pub labeled: u64,
    pub errors: Vec<String>,
}

impl VerifyReport {
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }
    fn err(&mut self, msg: impl Into<String>) {
        self.errors.push(msg.into());
    }
}

/// Walks every inode of an EROFS image and validates its structure:
/// nid bounds, xattr parsing (incl. security.selinux consistency),
/// symlink targets, sorted directory entries and full decompression of
/// every compressed extent to `i_size`. Returns a summary; structural
/// problems are collected in [`VerifyReport::errors`] (the function
/// only returns `Err` when the image cannot be opened at all).
pub fn verify_image(path: &Path) -> Result<VerifyReport> {
    let r = ErofsReader::open(path)?;
    let image_len = std::fs::metadata(path).map_err(DnaError::Io)?.len();
    let mut rep = VerifyReport {
        image_len,
        block_size: r.block_size(),
        blocks: r.sb.blocks as u64,
        ..Default::default()
    };
    r.verify(&mut rep)?;
    Ok(rep)
}

fn valid_xattr_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b > 0x20 && b < 0x7f)
}

fn file_type_of_mode(mode: u16) -> u8 {
    match mode & 0o170000 {
        0o040000 => crate::erofs::EROFS_FT_DIR,
        0o100000 => crate::erofs::EROFS_FT_REG_FILE,
        0o120000 => crate::erofs::EROFS_FT_SYMLINK,
        0o020000 => crate::erofs::EROFS_FT_CHRDEV,
        0o060000 => crate::erofs::EROFS_FT_BLKDEV,
        0o010000 => crate::erofs::EROFS_FT_FIFO,
        0o140000 => crate::erofs::EROFS_FT_SOCK,
        _ => 0,
    }
}

fn join_path(base: &str, name: &str) -> String {
    if base.is_empty() || base == "/" {
        format!("/{name}")
    } else {
        format!("{base}/{name}")
    }
}

#[derive(Default)]
struct CountSink(u64);

impl Write for CountSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 += buf.len() as u64;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl crate::erofs::zmap::ReadAt for ErofsReader {
    fn read_at(&self, off: u64, len: usize) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; len];
        let n = read_up_to(&self.file, off, &mut buf)?;
        if n < len {
            return Err(DnaError::format(format!(
                "erofs: short read at offset {off}: wanted {len} bytes, got {n}"
            )));
        }
        Ok(buf)
    }
}

fn write_zeros<W: Write>(w: &mut W, mut n: usize) -> Result<()> {
    const ZERO: [u8; 8192] = [0u8; 8192];
    while n > 0 {
        let take = n.min(ZERO.len());
        w.write_all(&ZERO[..take]).map_err(DnaError::Io)?;
        n -= take;
    }
    Ok(())
}

#[cfg(unix)]
fn read_up_to(file: &File, off: u64, buf: &mut [u8]) -> Result<usize> {
    let mut done = 0usize;
    while done < buf.len() {
        match file.read_at(&mut buf[done..], off + done as u64) {
            Ok(0) => break,
            Ok(n) => done += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(DnaError::Io(e)),
        }
    }
    Ok(done)
}

#[cfg(windows)]
fn read_up_to(file: &File, off: u64, buf: &mut [u8]) -> Result<usize> {
    let mut done = 0usize;
    while done < buf.len() {
        match file.seek_read(&mut buf[done..], off + done as u64) {
            Ok(0) => break,
            Ok(n) => done += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(DnaError::Io(e)),
        }
    }
    Ok(done)
}

#[cfg(not(any(unix, windows)))]
fn read_up_to(_file: &File, _off: u64, _buf: &mut [u8]) -> Result<usize> {
    Err(DnaError::unsupported("erofs reader requires unix positional reads"))
}

fn read_exact_vec(file: &File, off: u64, len: usize) -> Result<Vec<u8>> {
    let mut buf = vec![0u8; len];
    let n = read_up_to(file, off, &mut buf)?;
    if n < len {
        // Zero-pad short reads at EOF for index/xattr probes; callers
        // that need exact file data check lengths themselves. For file
        // data this only matters on truncated images.
        buf.truncate(n);
        if n == 0 && len > 0 {
            return Err(DnaError::format(format!(
                "erofs: unexpected EOF at offset {off} (wanted {len} bytes)"
            )));
        }
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::erofs::test_image;

    fn write_temp(bytes: &[u8]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.erofs");
        std::fs::write(&path, bytes).unwrap();
        (dir, path)
    }

    #[test]
    fn open_and_verify_checksum() {
        let (_d, path) = write_temp(&test_image::build());
        let r = ErofsReader::open(&path).unwrap();
        assert_eq!(r.block_size(), 4096);
        assert_eq!(r.root_nid(), test_image::ROOT_NID);
    }

    #[test]
    fn bad_checksum_rejected() {
        let mut img = test_image::build();
        img[1024 + 20] ^= 0xFF;
        let (_d, path) = write_temp(&img);
        assert!(ErofsReader::open(&path).is_err());
    }

    #[test]
    fn read_plain_inline_symlink_chunk() {
        let (_d, path) = write_temp(&test_image::build());
        let r = ErofsReader::open(&path).unwrap();

        let ino = r.read_inode(test_image::PLAIN_NID).unwrap();
        assert!(ino.is_reg());
        assert_eq!(r.read_all(&ino).unwrap(), test_image::plain_content());

        let ino = r.read_inode(test_image::INLINE_NID).unwrap();
        assert_eq!(r.read_all(&ino).unwrap(), test_image::INLINE_CONTENT);

        let ino = r.read_inode(test_image::SYMLINK_NID).unwrap();
        assert!(ino.is_symlink());
        assert_eq!(r.read_symlink(&ino).unwrap(), test_image::SYMLINK_TARGET);

        let ino = r.read_inode(test_image::CHUNK_NID).unwrap();
        assert_eq!(r.read_all(&ino).unwrap(), test_image::chunk_content());

        let ino = r.read_inode(test_image::INNER_NID).unwrap();
        assert_eq!(r.read_all(&ino).unwrap(), test_image::INNER_CONTENT);
    }

    #[test]
    fn read_root_dir_and_subdir() {
        let (_d, path) = write_temp(&test_image::build());
        let r = ErofsReader::open(&path).unwrap();
        let root = r.read_inode(r.root_nid()).unwrap();
        let entries = r.read_dir(&root).unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["chunk_file", "inline_file", "plain_file", "subdir", "symlink"]
        );
        let sub = entries.iter().find(|e| e.name == "subdir").unwrap();
        assert_eq!(sub.nid, test_image::SUBDIR_NID);
        assert_eq!(sub.file_type, crate::erofs::EROFS_FT_DIR);

        let sub_ino = r.read_inode(sub.nid).unwrap();
        let inner = r.read_dir(&sub_ino).unwrap();
        assert_eq!(inner.len(), 1);
        assert_eq!(inner[0].name, "inner.txt");
        assert_eq!(inner[0].nid, test_image::INNER_NID);
    }

    #[test]
    fn inline_xattr_and_security() {
        let (_d, path) = write_temp(&test_image::build());
        let r = ErofsReader::open(&path).unwrap();
        let ino = r.read_inode(test_image::INLINE_NID).unwrap();
        let xs = r.xattrs(&ino).unwrap();
        assert_eq!(xs.len(), 1);
        assert_eq!(xs[0].0, "security.selinux");
        assert_eq!(xs[0].1, test_image::SELINUX_LABEL.as_bytes());
        let (label, caps) = r.security(&ino);
        assert_eq!(label.as_deref(), Some(test_image::SELINUX_LABEL));
        assert_eq!(caps, 0);
        // The strict parser must agree with the lenient one on valid data.
        assert_eq!(r.xattrs_strict(&ino).unwrap(), xs);
    }

    #[test]
    fn map_blocks_plain_and_chunk_hole() {
        let (_d, path) = write_temp(&test_image::build());
        let r = ErofsReader::open(&path).unwrap();
        let plain = r.read_inode(test_image::PLAIN_NID).unwrap();
        let m = r.map_blocks(&plain, 4096).unwrap();
        assert_eq!(m.m_la, 4096);
        assert!(!m.encoded && !m.hole);

        let chunk = r.read_inode(test_image::CHUNK_NID).unwrap();
        let m0 = r.map_blocks(&chunk, 0).unwrap();
        assert!(!m0.hole);
        let m1 = r.map_blocks(&chunk, 4096).unwrap();
        assert!(m1.hole);
        let m2 = r.map_blocks(&chunk, 8192).unwrap();
        assert!(!m2.hole);
    }

    #[test]
    fn verify_reports_label_inconsistency() {
        let (_d, path) = write_temp(&test_image::build());
        let rep = verify_image(&path).unwrap();
        // test_image labels only inline_file; the checker must flag it.
        assert!(
            rep.errors.iter().any(|e| e.contains("security.selinux")),
            "{:#?}",
            rep.errors
        );
        assert!(rep.inodes >= 6);
    }
}
