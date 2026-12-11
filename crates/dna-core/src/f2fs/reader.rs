//! Read-only F2FS reader.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::f2fs::layout::*;
use crate::f2fs::*;
use crate::{DnaError, Result};

#[derive(Debug, Clone)]
pub struct DirEntry { pub ino: u32, pub name: Vec<u8>, pub file_type: u8 }

#[derive(Debug, Clone)]
pub struct Inode {
    pub ino: u32,
    pub raw: F2fsInode,
    pub block: Vec<u8>,
}
impl Inode {
    pub fn mode(&self) -> u16 { self.raw.i_mode }
    pub fn is_encrypted(&self) -> bool { self.raw.i_flags & F2FS_ENCRYPT_FL != 0 }
}

/// (slots, bitmap_len, dentries_offset_in_inline_area, filenames_offset)
pub(crate) fn inline_dentry_params(inode: &F2fsInode) -> (usize, usize, usize, usize) {
    let cap = inode.max_inline_data();
    let mut slots = cap / (DENTRY_SIZE + F2FS_SLOT_LEN);
    let mut bitmap_len = (slots + 7) / 8;
    if cap > bitmap_len + 3 { slots = (cap - bitmap_len - 3) / (DENTRY_SIZE + F2FS_SLOT_LEN); bitmap_len = (slots + 7) / 8; }
    let dentries_off = bitmap_len + 3;
    let filenames_off = dentries_off + slots * DENTRY_SIZE;
    (slots, bitmap_len, dentries_off, filenames_off)
}

pub struct F2fsReader {
    file: File,
    pub sb: Superblock,
    pub ckpt: Checkpoint,
    pub block_size: u32,
    nat_journal: HashMap<u32, NatEntry>,
    nat_bitmap: Vec<u8>,
}

fn bit_le(bitmap: &[u8], bit: usize) -> bool {
    bitmap.get(bit / 8).map(|b| b & (1 << (bit % 8)) != 0).unwrap_or(false)
}

pub(crate) fn dna_debug() -> bool { std::env::var_os("DNA_DEBUG").is_some() }

fn zstd_decompress_cluster(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut remaining = data;
    loop {
        if remaining.is_empty() { break; }
        let mut dec = ruzstd::decoding::StreamingDecoder::new(Cursor::new(remaining))
            .map_err(|e| DnaError::other(format!("f2fs: zstd decompress: {e}")))?;
        dec.read_to_end(&mut out)
            .map_err(|e| DnaError::other(format!("f2fs: zstd decompress: {e}")))?;
        let consumed = dec.decoder.bytes_read_from_source() as usize;
        if consumed == 0 || consumed >= remaining.len() { break; }
        remaining = &remaining[consumed..];
    }
    Ok(out)
}

impl F2fsReader {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let bs = BLOCK_SIZE_DEFAULT as u64;
        let mut sb = None;
        for blk in [0u64, 1u64] {
            let mut buf = vec![0u8; 4096];
            file.seek(SeekFrom::Start(blk * bs + SUPER_OFFSET))?;
            if file.read_exact(&mut buf).is_err() { continue; }
            if let Some(s) = Superblock::parse(&buf) { sb = Some(s); break; }
        }
        let sb = sb.ok_or_else(|| DnaError::format("f2fs: invalid superblock"))?;
        let block_size = sb.block_size();
        let blocks_per_seg = sb.blocks_per_seg();
        let mut r = Self { file, sb, ckpt: Checkpoint::default(), block_size, nat_journal: HashMap::new(), nat_bitmap: Vec::new() };

        let mut best: Option<(u64, u32, Checkpoint, Vec<u8>)> = None;
        let mut diag: Vec<String> = Vec::new();
        for pack in 0..2u32 {
            let start = r.sb.cp_blkaddr + pack * blocks_per_seg;
            let head = match r.read_block(start) { Ok(b) => b, Err(e) => { diag.push(format!("pack{pack} blk{start}: read head: {e}")); continue; } };
            let ck = match Checkpoint::parse(&head) { Some(c) => c, None => { diag.push(format!("pack{pack} blk{start}: checkpoint parse failed (len={})", head.len())); continue; } };
            let total = ck.cp_pack_total_block_count;
            if total == 0 || total > blocks_per_seg { diag.push(format!("pack{pack} blk{start}: ver=0x{:x} cp_pack_total_block_count={total} out of range 1..={blocks_per_seg} flags=0x{:x} start_sum={}", ck.checkpoint_ver, ck.ckpt_flags, ck.cp_pack_start_sum)); continue; }
            let tail_blk = start + total - 1;
            let tail = match r.read_block(tail_blk) { Ok(b) => b, Err(e) => { diag.push(format!("pack{pack} blk{start}: read tail blk{tail_blk}: {e}")); continue; } };
            let tail_ck = match Checkpoint::parse(&tail) { Some(c) => c, None => { diag.push(format!("pack{pack} blk{start}: tail blk{tail_blk} parse failed")); continue; } };
            if tail_ck.checkpoint_ver != ck.checkpoint_ver { diag.push(format!("pack{pack} blk{start}: ver=0x{:x} tail blk{tail_blk} ver=0x{:x} mismatch total={total}", ck.checkpoint_ver, tail_ck.checkpoint_ver)); continue; }
            if best.as_ref().map(|(v, _, _, _)| ck.checkpoint_ver > *v).unwrap_or(true) {
                best = Some((ck.checkpoint_ver, start, ck, head));
            }
        }
        let (_ver, pack_start, ckpt, head) = best.ok_or_else(|| DnaError::format(format!("f2fs: no valid checkpoint (cp_blkaddr={}, blocks_per_seg={}): {}", r.sb.cp_blkaddr, blocks_per_seg, diag.join("; "))))?;

        let need = CKPT_BITMAP_OFF + ckpt.sit_ver_bitmap_bytesize as usize + ckpt.nat_ver_bitmap_bytesize as usize;
        let mut stream = head.clone();
        let mut blk = pack_start + 1;
        while stream.len() < need {
            match r.read_block(blk) { Ok(b) => stream.extend_from_slice(&b), Err(_) => break }
            blk += 1;
        }
        let sit_sz = ckpt.sit_ver_bitmap_bytesize as usize;
        let nat_sz = ckpt.nat_ver_bitmap_bytesize as usize;
        // Primary offset is the real struct size (244). Validate by
        // resolving the root inode through the NAT area (bypassing
        // the journal): the correct bitmap yields a node block whose
        // footer nid == root_ino. Fall back to legacy offsets only
        // if none validate (e.g. journal-only synthetic images).
        let mut chosen: Option<Vec<u8>> = None;
        for cand_off in [CKPT_BITMAP_OFF, 196usize, 192usize] {
            let nat_off = cand_off + sit_sz;
            if stream.len() < nat_off + nat_sz { continue; }
            let cand = stream[nat_off..nat_off + nat_sz].to_vec();
            if chosen.is_none() { chosen = Some(cand.clone()); }
            let root = r.sb.root_ino;
            if root == 0 || nat_sz == 0 { continue; }
            let block_num = (root as usize) / NAT_ENTRY_PER_BLOCK;
            let ver_bit = bit_le(&cand, block_num) as u32;
            let nat_blk = r.sb.nat_blkaddr + block_num as u32 * 2 + ver_bit;
            if let Ok(b) = r.read_block(nat_blk) {
                if NodeFooter::parse(&b).nid == root { chosen = Some(cand); break; }
            }
        }
        if let Some(bm) = chosen { r.nat_bitmap = bm; }
        r.ckpt = ckpt.clone();
        r.load_nat_journal(pack_start);
        Ok(r)
    }

    fn load_nat_journal(&mut self, pack_start: u32) {
        let sum_blkaddr = pack_start + self.ckpt.cp_pack_start_sum;
        let block = match self.read_block(sum_blkaddr) { Ok(b) => b, Err(_) => return };
        // Validate entries before trusting the journal over the NAT area:
        // a misdetected journal type (e.g. SIT journal or summary entries
        // read as NAT) must not override on-disk NAT blocks. Require a
        // plausible block address (< block_count, or NEW/NULL) and bound
        // the count by the space actually present in the block.
        let valid = |ne: &NatEntry| ne.block_addr == 0 || ne.block_addr == NEW_ADDR || (ne.block_addr as u64) < self.sb.block_count;
        if self.ckpt.ckpt_flags & CP_COMPACT_SUM_FLAG != 0 {
            if block.len() < 4 { return; }
            let n_nats = u16_at(&block, 0) as usize;
            let max = block.len().saturating_sub(4) / JOURNAL_ENTRY_SIZE;
            let mut o = 4usize;
            for _ in 0..n_nats.min(max) {
                if o + JOURNAL_ENTRY_SIZE > block.len() { break; }
                let nid = u32_at(&block, o);
                let ne = NatEntry::parse(&block[o + 4..o + 4 + 9]);
                if nid != 0 && valid(&ne) { self.nat_journal.insert(nid, ne); }
                o += JOURNAL_ENTRY_SIZE;
            }
        } else {
            let o = SUMMARY_JOURNAL_OFFSET;
            if block.len() < o + 4 { return; }
            let n_nats = u16_at(&block, o) as usize;
            let max = block.len().saturating_sub(o + 4) / JOURNAL_ENTRY_SIZE;
            let mut p = o + 4;
            for _ in 0..n_nats.min(max) {
                if p + JOURNAL_ENTRY_SIZE > block.len() { break; }
                let nid = u32_at(&block, p);
                let ne = NatEntry::parse(&block[p + 4..p + 4 + 9]);
                if nid != 0 && valid(&ne) { self.nat_journal.insert(nid, ne); }
                p += JOURNAL_ENTRY_SIZE;
            }
        }
    }

    pub fn read_block(&self, blk: u32) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; self.block_size as usize];
        self.read_block_at(blk, &mut buf)?;
        Ok(buf)
    }

    fn read_block_at(&self, blk: u32, buf: &mut [u8]) -> Result<()> {
        let mut f = self.file.try_clone()?;
        f.seek(SeekFrom::Start(blk as u64 * self.block_size as u64))?;
        f.read_exact(buf)?;
        Ok(())
    }

    pub fn is_sparse_image(&self) -> bool { false }

    pub fn nid_to_blkaddr(&self, nid: u32) -> Result<u32> {
        if nid == 0 { return Ok(0); }
        if let Some(ne) = self.nat_journal.get(&nid) {
            if dna_debug() { eprintln!("f2fs: NAT journal nid={} -> blkaddr={} ino={} ver={}", nid, ne.block_addr, ne.ino, ne.version); }
            return Ok(ne.block_addr);
        }
        let block_num = (nid as usize) / NAT_ENTRY_PER_BLOCK;
        let idx = (nid as usize) % NAT_ENTRY_PER_BLOCK;
        let ver_bit = bit_le(&self.nat_bitmap, block_num) as u32;
        let blk = self.sb.nat_blkaddr + block_num as u32 * 2 + ver_bit;
        let block = self.read_block(blk)?;
        let o = idx * NAT_ENTRY_SIZE;
        if o + 9 > block.len() { return Err(DnaError::format(format!("f2fs: NAT entry out of range nid={nid} block_num={block_num} idx={idx} off={o} blk={blk} nat_blkaddr={} ver_bit={ver_bit}", self.sb.nat_blkaddr))); }
        let addr = NatEntry::parse(&block[o..o + 9]).block_addr;
        if dna_debug() { eprintln!("f2fs: NAT nid={} -> blkaddr={} (nat_blk={} block_num={} idx={} ver_bit={} nat_blkaddr={})", nid, addr, blk, block_num, idx, ver_bit, self.sb.nat_blkaddr); }
        Ok(addr)
    }

    pub fn read_inode(&self, ino: u32) -> Result<Inode> {
        let blk = self.nid_to_blkaddr(ino)?;
        if blk == 0 || blk == NEW_ADDR { return Err(DnaError::format(format!("f2fs: invalid inode block for ino={ino} blkaddr={blk} (nid_to_blkaddr via NAT journal/area, nat_blkaddr={})", self.sb.nat_blkaddr))); }
        let block = self.read_block(blk)?;
        let footer = NodeFooter::parse(&block);
        if footer.nid != ino || (footer.ino != ino && footer.ino != 0) {
            if footer.nid != ino { return Err(DnaError::format(format!("f2fs: inode footer mismatch for ino={} blkaddr={} footer.nid={} footer.ino={} footer_off={}", ino, blk, footer.nid, footer.ino, NODE_FOOTER_OFF))); }
        }
        let raw = F2fsInode::parse(&block);
        if dna_debug() {
            let a0 = raw.i_addr.get(0).copied().unwrap_or(0);
            let a1 = raw.i_addr.get(1).copied().unwrap_or(0);
            let a2 = raw.i_addr.get(2).copied().unwrap_or(0);
            let a3 = raw.i_addr.get(3).copied().unwrap_or(0);
            eprintln!("f2fs: inode ino={} blkaddr={} i_mode=0x{:x} i_size={} i_inline=0x{:x} i_ext_blkaddr={} i_ext_len={} i_addr[0..4]=[{}, {}, {}, {}]", ino, blk, raw.i_mode, raw.i_size, raw.i_inline, raw.i_ext_blkaddr, raw.i_ext_len, a0, a1, a2, a3);
        }
        Ok(Inode { ino, raw, block })
    }

    fn read_node_block(&self, nid: u32) -> Result<Vec<u8>> {
        let blk = self.nid_to_blkaddr(nid)?;
        if blk == 0 || blk == NEW_ADDR { return Ok(vec![0u8; self.block_size as usize]); }
        self.read_block(blk)
    }

    pub fn data_blkaddr(&self, inode: &Inode, logical: u64) -> Result<u32> {
        let raw = &inode.raw;
        let per_inode = raw.addrs_per_inode() as u64;
        let extra = raw.extra_words() as u64;
        if logical < per_inode {
            let a = raw.i_addr.get((extra + logical) as usize).copied().unwrap_or(0);
            if dna_debug() { eprintln!("f2fs: data ino={} logical={} -> blkaddr={} (direct slot={})", inode.ino, logical, a, extra + logical); }
            return Ok(a);
        }
        let mut idx = logical - per_inode;
        let per_block = ADDRS_PER_BLOCK as u64;
        for slot in 0..2 {
            if idx < per_block {
                let nid = raw.i_nid[slot];
                if nid == 0 { return Ok(0); }
                let node = self.read_node_block(nid)?;
                let a = u32_at(&node, idx as usize * 4);
                if dna_debug() { eprintln!("f2fs: data ino={} logical={} -> blkaddr={} (single-indirect nid={})", inode.ino, logical, a, nid); }
                return Ok(a);
            }
            idx -= per_block;
        }
        for slot in 2..4 {
            if idx < per_block * per_block {
                let nid = raw.i_nid[slot];
                if nid == 0 { return Ok(0); }
                let node = self.read_node_block(nid)?;
                let child_nid = u32_at(&node, (idx / per_block) as usize * 4);
                if child_nid == 0 { return Ok(0); }
                let child = self.read_node_block(child_nid)?;
                let a = u32_at(&child, (idx % per_block) as usize * 4);
                if dna_debug() { eprintln!("f2fs: data ino={} logical={} -> blkaddr={} (double-indirect nid={} child={})", inode.ino, logical, a, nid, child_nid); }
                return Ok(a);
            }
            idx -= per_block * per_block;
        }
        let nid = raw.i_nid[4];
        if nid == 0 { return Ok(0); }
        let node = self.read_node_block(nid)?;
        let first_nid = u32_at(&node, (idx / (per_block * per_block)) as usize * 4);
        if first_nid == 0 { return Ok(0); }
        let mid = self.read_node_block(first_nid)?;
        let rem = idx % (per_block * per_block);
        let child_nid = u32_at(&mid, (rem / per_block) as usize * 4);
        if child_nid == 0 { return Ok(0); }
        let child = self.read_node_block(child_nid)?;
        let a = u32_at(&child, (rem % per_block) as usize * 4);
        if dna_debug() { eprintln!("f2fs: data ino={} logical={} -> blkaddr={} (triple-indirect)", inode.ino, logical, a); }
        Ok(a)
    }

    fn inline_data_bytes(&self, inode: &Inode) -> Vec<u8> {
        let start = INODE_I_ADDR_OFF + (inode.raw.extra_words() + 1) * 4;
        let max = inode.raw.max_inline_data();
        let end = (start + max).min(inode.block.len());
        if start >= end { return Vec::new(); }
        inode.block[start..end].to_vec()
    }

    pub fn read_file_to<W: Write>(&self, inode: &Inode, w: &mut W) -> Result<()> {
        let size = inode.raw.i_size as usize;
        if inode.raw.i_inline & F2FS_INLINE_DATA != 0 {
            let data = self.inline_data_bytes(inode);
            let n = size.min(data.len());
            w.write_all(&data[..n])?;
            if n < size { w.write_all(&vec![0u8; size - n])?; }
            return Ok(());
        }
        let bs = self.block_size as usize;
        let compressed = inode.raw.i_flags & F2FS_COMPR_FL != 0;
        if compressed {
            let cluster_blocks = 1usize << inode.raw.i_log_cluster_size;
            let mut logical = 0u64;
            let mut remaining = size;
            while remaining > 0 {
                let first = self.data_blkaddr(inode, logical)?;
                if first == COMPRESS_ADDR {
                    let mut payload_block = Vec::new();
                    for i in 1..=cluster_blocks {
                        let a = self.data_blkaddr(inode, logical + i as u64)?;
                        if a == 0 || a == NEW_ADDR || a == COMPRESS_ADDR { continue; }
                        payload_block.extend_from_slice(&self.read_block(a)?);
                    }
                    if payload_block.len() < 24 { return Err(DnaError::unsupported("f2fs: compressed cluster too short")); }
                    let clen = u32_at(&payload_block, 0) as usize;
                    let start = 24usize;
                    let end = (start + clen).min(payload_block.len());
                    let expected = cluster_blocks * bs;
                    let algo = inode.raw.i_compress_algorithm;
                    let decompressed: Vec<u8> = match algo {
                        1 => lz4_flex::block::decompress(&payload_block[start..end], expected)
                            .map_err(|e| DnaError::other(format!("f2fs: lz4 decompress: {}", e)))?,
                        2 => zstd_decompress_cluster(&payload_block[start..end])?,
                        0 | 3 => return Err(DnaError::unsupported("f2fs: LZO/LZORLE compression unsupported")),
                        other => return Err(DnaError::unsupported(format!("f2fs: unknown compression algorithm {}", other))),
                    };
                    let take = remaining.min(decompressed.len());
                    w.write_all(&decompressed[..take])?;
                    remaining -= take;
                    logical += cluster_blocks as u64;
                } else {
                    for _ in 0..cluster_blocks {
                        if remaining == 0 { break; }
                        let a = self.data_blkaddr(inode, logical)?;
                        let take = remaining.min(bs);
                        if a == 0 || a == NEW_ADDR || a == COMPRESS_ADDR {
                            w.write_all(&vec![0u8; take])?;
                        } else {
                            let b = self.read_block(a)?;
                            w.write_all(&b[..take])?;
                        }
                        remaining -= take;
                        logical += 1;
                    }
                }
            }
            return Ok(());
        }
        let mut remaining = size;
        let mut logical = 0u64;
        while remaining > 0 {
            let take = remaining.min(bs);
            let a = self.data_blkaddr(inode, logical)?;
            if a == 0 || a == NEW_ADDR || a == COMPRESS_ADDR {
                w.write_all(&vec![0u8; take])?;
            } else {
                let b = self.read_block(a)?;
                w.write_all(&b[..take.min(b.len())])?;
                if take > b.len() { w.write_all(&vec![0u8; take - b.len()])?; }
            }
            remaining -= take;
            logical += 1;
        }
        Ok(())
    }

    pub fn read_file_vec(&self, inode: &Inode) -> Result<Vec<u8>> {
        let mut v = Vec::new();
        self.read_file_to(inode, &mut v)?;
        Ok(v)
    }

    pub fn read_dir(&self, inode: &Inode) -> Result<Vec<DirEntry>> {
        let mut out = Vec::new();
        if inode.raw.i_inline & F2FS_INLINE_DENTRY != 0 {
            let (slots, bitmap_len, dentries_off, filenames_off) = inline_dentry_params(&inode.raw);
            let start = INODE_I_ADDR_OFF + (inode.raw.extra_words() + 1) * 4;
            let data = &inode.block[start..];
            if data.len() < filenames_off { return Ok(out); }
            let mut i = 0usize;
            while i < slots {
                if data[i / 8] & (1 << (i % 8)) == 0 { i += 1; continue; }
                let o = dentries_off + i * DENTRY_SIZE;
                if o + DENTRY_SIZE > data.len() { break; }
                let d = Dentry { hash: u32_at(data, o), ino: u32_at(data, o + 4), name_len: u16_at(data, o + 8), file_type: data[o + 10] };
                if d.ino == 0 || d.name_len == 0 || d.name_len as usize > F2FS_NAME_LEN { i += 1; continue; }
                let nl = d.name_len as usize;
                let fo = filenames_off + i * F2FS_SLOT_LEN;
                let mut name = Vec::new();
                let mut pos = fo;
                while name.len() < nl && pos + F2FS_SLOT_LEN <= data.len() { name.extend_from_slice(&data[pos..pos + F2FS_SLOT_LEN]); pos += F2FS_SLOT_LEN; }
                name.truncate(nl);
                i += (nl + F2FS_SLOT_LEN - 1) / F2FS_SLOT_LEN;
                if name == b"." || name == b".." { continue; }
                let _ = bitmap_len;
                out.push(DirEntry { ino: d.ino, name, file_type: d.file_type });
            }
            if dna_debug() { eprintln!("f2fs: read_dir ino={} inline entries={}", inode.ino, out.len()); }
            return Ok(out);
        }
        let bs = self.block_size as u64;
        let mut nblocks = (inode.raw.i_size + bs - 1) / bs;
        if nblocks == 0 { nblocks = 1; }
        for logical in 0..nblocks {
            let a = self.data_blkaddr(inode, logical)?;
            if a == 0 || a == NEW_ADDR || a == COMPRESS_ADDR { continue; }
            let block = self.read_block(a)?;
            let mut entries = Vec::new();
            parse_dentry_block(&block, &mut entries);
            for (d, name) in entries { out.push(DirEntry { ino: d.ino, name, file_type: d.file_type }); }
        }
        if dna_debug() { eprintln!("f2fs: read_dir ino={} i_size={} entries={}", inode.ino, inode.raw.i_size, out.len()); }
        Ok(out)
    }

    pub fn read_all_xattrs(&self, inode: &Inode) -> Result<Vec<u8>> {
        let mut buf = Vec::new();
        let words = inode.raw.inline_xattr_words();
        if inode.raw.i_inline & F2FS_INLINE_XATTR != 0 && words > 0 {
            let start_word = ADDRS_PER_INODE_RAW - words;
            let start = INODE_I_ADDR_OFF + start_word * 4;
            let end = INODE_I_ADDR_OFF + ADDRS_PER_INODE_RAW * 4;
            if end <= inode.block.len() && start < end { buf.extend_from_slice(&inode.block[start..end]); }
        }
        if inode.raw.i_xattr_nid != 0 {
            if let Ok(node) = self.read_node_block(inode.raw.i_xattr_nid) {
                for i in 0..ADDRS_PER_INODE_RAW {
                    let a = u32_at(&node, i * 4);
                    if a == 0 || a == NEW_ADDR || a == COMPRESS_ADDR { continue; }
                    if let Ok(b) = self.read_block(a) { buf.extend_from_slice(&b); }
                }
            }
        }
        Ok(buf)
    }

    pub fn security(&self, inode: &Inode) -> (Option<String>, u64) {
        let mut label = None;
        let mut caps = 0u64;
        let buf = match self.read_all_xattrs(inode) { Ok(b) => b, Err(_) => return (None, 0) };
        for ent in parse_xattrs(&buf) {
            if ent.e_name_index != 6 { continue; }
            if ent.name == b"selinux" {
                if !ent.value.contains(&0) {
                    label = Some(String::from_utf8_lossy(&ent.value).into_owned());
                }
            } else if ent.name == b"capability" {
                caps = crate::fsmeta::parse_capability(&ent.value);
            }
        }
        (label, caps)
    }

    pub fn root_ino(&self) -> u32 { self.sb.root_ino }
}

pub fn is_sparse(path: &Path) -> bool {
    use std::io::Read as _;
    if let Ok(mut f) = File::open(path) {
        let mut b = [0u8; 4];
        if f.read_exact(&mut b).is_ok() { return u32::from_le_bytes(b) == 0xED26_FF3A; }
    }
    false
}
