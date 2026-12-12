use std::collections::{BTreeMap, HashSet, VecDeque};
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use super::{
    incompat, ro_compat, Extent, ExtentHeader, ExtentIdx, GroupDesc, Inode,
    EXT4_EA_INODE_FL, EXT4_EXTENTS_FL, EXT4_INLINE_DATA_FL, EXT4_SUPER_MAGIC, EXTENT_MAGIC,
};
use crate::{DnaError, Result};

fn ceil_div(a: u64, b: u64) -> u64 {
    if b == 0 { 0 } else { a.div_ceil(b) }
}
fn is_pow(n: u64, p: u64) -> bool {
    if n == 0 { return false; }
    let mut v = 1u64;
    while v < n { v = v.saturating_mul(p); }
    v == n
}
fn has_super(g: u64) -> bool {
    g == 0 || g == 1 || is_pow(g, 3) || is_pow(g, 5) || is_pow(g, 7)
}
fn wr32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}
fn wr16(b: &mut [u8], off: usize, v: u16) {
    b[off..off + 2].copy_from_slice(&v.to_le_bytes());
}
fn rd32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn read_exact_at(f: &mut std::fs::File, off: u64, buf: &mut [u8]) -> Result<()> {
    f.seek(SeekFrom::Start(off))?;
    let mut filled = 0usize;
    while filled < buf.len() {
        match f.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => { filled += n; }
            Err(e) => return Err(e.into()),
        }
    }
    for b in &mut buf[filled..] { *b = 0; }
    Ok(())
}
fn write_at(f: &mut std::fs::File, off: u64, data: &[u8]) -> Result<()> {
    f.seek(SeekFrom::Start(off))?;
    f.write_all(data)?;
    Ok(())
}
fn read_block(f: &mut std::fs::File, blk: u64, bs: u64) -> Result<Vec<u8>> {
    let mut v = vec![0u8; bs as usize];
    read_exact_at(f, blk * bs, &mut v)?;
    Ok(v)
}
fn write_block(f: &mut std::fs::File, blk: u64, bs: u64, data: &[u8]) -> Result<()> {
    write_at(f, blk * bs, data)
}

struct Layout {
    bs: u64,
    first: u64,
    bpg: u64,
    ipg: u64,
    inode_size: u64,
    itable_blocks: u64,
    gdt_blocks_old: u64,
    descs: Vec<GroupDesc>,
}

impl Layout {
    fn group_start(&self, g: u64) -> u64 { self.first + g * self.bpg }
    fn metadata_blocks(&self, g: u64) -> Vec<u64> {
        let mut v = Vec::new();
        let mut cur = self.group_start(g);
        if has_super(g) {
            v.push(cur); cur += 1;
            for _ in 0..self.gdt_blocks_old { v.push(cur); cur += 1; }
        }
        let gd = &self.descs[g as usize];
        v.push(gd.block_bitmap);
        v.push(gd.inode_bitmap);
        for b in gd.inode_table..gd.inode_table + self.itable_blocks { v.push(b); }
        let _ = cur;
        v
    }
    fn metadata_end(&self, g: u64) -> u64 {
        self.descs[g as usize].inode_table + self.itable_blocks
    }
    fn inode_offset(&self, ino: u32) -> u64 {
        let idx = (ino - 1) as u64;
        let g = idx / self.ipg;
        let within = idx % self.ipg;
        let gd = &self.descs[g as usize];
        gd.inode_table * self.bs + within * self.inode_size
    }
}

struct Ctx {
    bs: u64,
    target: u64,
    mapping: BTreeMap<u64, u64>,
    extra_pool: VecDeque<u64>,
    target_used: HashSet<u64>,
    visited_extent: HashSet<u64>,
    visited_indirect: HashSet<u64>,
}

impl Ctx {
    fn map_block(&self, b: u64) -> Result<u64> {
        if b < self.target { return Ok(b); }
        self.mapping.get(&b).copied().ok_or_else(|| {
            DnaError::other(format!("resize2fs: block {} beyond new size {} has no relocation target (bitmap inconsistent)", b, self.target))
        })
    }
    fn transform_extents(&self, exts: &[Extent]) -> Result<Vec<Extent>> {
        let mut out: Vec<Extent> = Vec::new();
        let push_run = |logical: u32, phys: u64, len: u32, uninit: bool, out: &mut Vec<Extent>| {
            if len == 0 { return; }
            let ee_len = if uninit { (len + 32768) as u16 } else { len as u16 };
            out.push(Extent {
                ee_block: logical,
                ee_len,
                ee_start_hi: (phys >> 32) as u16,
                ee_start_lo: phys as u32,
            });
        };
        for e in exts {
            let raw = e.ee_len as u32;
            if raw == 0 { continue; }
            let uninit = raw > 32768;
            let len = if uninit { raw - 32768 } else { raw };
            let start = e.start();
            let end = start + len as u64;
            if end <= self.target {
                out.push(e.clone());
                continue;
            }
            if uninit {
                if start >= self.target {
                    let first = self.map_block(start)?;
                    let mut contiguous = true;
                    for i in 0..len as u64 {
                        if self.map_block(start + i)? != first + i { contiguous = false; break; }
                    }
                    if !contiguous {
                        return Err(DnaError::unsupported("resize2fs: fragmented uninitialized extent beyond new size"));
                    }
                    let mut ne = e.clone();
                    ne.ee_start_lo = first as u32;
                    ne.ee_start_hi = (first >> 32) as u16;
                    out.push(ne);
                    continue;
                }
                return Err(DnaError::unsupported("resize2fs: uninitialized extent straddles new size"));
            }
            let mut logical = e.ee_block;
            let mut cur_start_phys: Option<u64> = None;
            let mut cur_len: u32 = 0;
            let mut cur_logical: u32 = logical;
            for i in 0..len as u64 {
                let phys = start + i;
                let new_phys = if phys < self.target { phys } else { self.map_block(phys)? };
                match cur_start_phys {
                    Some(cs) if cs + cur_len as u64 == new_phys && cur_logical + cur_len == logical => {
                        cur_len += 1;
                    }
                    _ => {
                        if let Some(cs) = cur_start_phys {
                            push_run(cur_logical, cs, cur_len, false, &mut out);
                        }
                        cur_start_phys = Some(new_phys);
                        cur_len = 1;
                        cur_logical = logical;
                    }
                }
                logical += 1;
            }
            if let Some(cs) = cur_start_phys {
                push_run(cur_logical, cs, cur_len, false, &mut out);
            }
        }
        Ok(out)
    }

    fn process_extent_node(&mut self, phys_orig: u64, f: &mut std::fs::File) -> Result<()> {
        if !self.visited_extent.insert(phys_orig) { return Ok(()); }
        let mapped = self.map_block(phys_orig)?;
        let mut buf = read_block(f, mapped, self.bs)?;
        let hdr = ExtentHeader::parse(&buf)?;
        if hdr.magic != EXTENT_MAGIC {
            return Err(DnaError::format("resize2fs: bad extent header in extent block"));
        }
        if hdr.depth == 0 {
            let mut exts = Vec::new();
            for i in 0..hdr.entries as usize {
                let off = 12 + i * 12;
                if off + 12 > buf.len() { break; }
                exts.push(Extent::parse(&buf[off..off + 12])?);
            }
            let new_exts = self.transform_extents(&exts)?;
            let per_leaf = ((self.bs as usize - 12) / 12) as u16;
            if new_exts.len() > per_leaf as usize {
                return Err(DnaError::unsupported("resize2fs: extent leaf would overflow after moving tail blocks"));
            }
            if new_exts != exts {
                let mut nb = vec![0u8; self.bs as usize];
                let nh = ExtentHeader { magic: EXTENT_MAGIC, entries: new_exts.len() as u16, max: if hdr.max == 0 { per_leaf } else { hdr.max }, depth: 0, generation: hdr.generation };
                nb[0..12].copy_from_slice(&nh.to_bytes());
                for (i, e) in new_exts.iter().enumerate() {
                    nb[12 + i * 12..24 + i * 12].copy_from_slice(&e.to_bytes());
                }
                buf = nb;
                write_block(f, mapped, self.bs, &buf)?;
            }
            Ok(())
        } else {
            let mut changed = false;
            let mut children: Vec<u64> = Vec::new();
            for i in 0..hdr.entries as usize {
                let off = 12 + i * 12;
                if off + 12 > buf.len() { break; }
                let idx = ExtentIdx::parse(&buf[off..off + 12])?;
                let leaf = idx.leaf();
                children.push(leaf);
                if leaf >= self.target {
                    let nl = self.map_block(leaf)?;
                    let mut nidx = idx.clone();
                    nidx.ei_leaf_lo = nl as u32;
                    nidx.ei_leaf_hi = (nl >> 32) as u16;
                    buf[off..off + 12].copy_from_slice(&nidx.to_bytes());
                    changed = true;
                }
            }
            if changed { write_block(f, mapped, self.bs, &buf)?; }
            for c in children { self.process_extent_node(c, f)?; }
            Ok(())
        }
    }

    fn process_indirect(&mut self, ptr_orig: u64, level: u32, f: &mut std::fs::File) -> Result<()> {
        if ptr_orig == 0 { return Ok(()); }
        if !self.visited_indirect.insert(ptr_orig) { return Ok(()); }
        let mapped = self.map_block(ptr_orig)?;
        let mut buf = read_block(f, mapped, self.bs)?;
        let mut changed = false;
        let n = (self.bs / 4) as usize;
        let mut entries: Vec<u32> = (0..n).map(|i| rd32(&buf, i * 4)).collect();
        for i in 0..n {
            let v = entries[i] as u64;
            if v == 0 { continue; }
            if level == 1 {
                if v >= self.target {
                    entries[i] = self.map_block(v)? as u32;
                    changed = true;
                }
            } else {
                self.process_indirect(v, level - 1, f)?;
                if v >= self.target {
                    entries[i] = self.map_block(v)? as u32;
                    changed = true;
                }
            }
        }
        if changed {
            for i in 0..n { wr32(&mut buf, i * 4, entries[i]); }
            write_block(f, mapped, self.bs, &buf)?;
        }
        Ok(())
    }
}

pub fn shrink(image: &Path, new_blocks: Option<u64>) -> Result<u64> {
    let mut f = OpenOptions::new().read(true).write(true).open(image)?;
    let file_len = f.metadata()?.len();
    let mut sb_bytes = vec![0u8; 1024];
    read_exact_at(&mut f, 1024, &mut sb_bytes)?;
    let sb = super::Superblock::parse(&sb_bytes)?;
    if sb.magic != EXT4_SUPER_MAGIC {
        return Err(DnaError::format("resize2fs: bad ext4 magic"));
    }
    let bs: u64 = 1024u64 << sb.log_block_size;
    if bs == 0 || !bs.is_power_of_two() {
        return Err(DnaError::format("resize2fs: bad block size"));
    }
    if sb.is_64bit() {
        return Err(DnaError::unsupported("resize2fs: 64bit filesystems are not supported"));
    }
    if sb.feature_incompat & (incompat::META_BG | incompat::FLEX_BG | incompat::ENCRYPT | incompat::EA_INODE | incompat::COMPRESSION | incompat::INLINE_DATA) != 0 {
        return Err(DnaError::unsupported("resize2fs: META_BG/FLEX_BG/ENCRYPT/EA_INODE/COMPRESSION/INLINE_DATA layouts are not supported"));
    }
    if sb.feature_ro_compat & (ro_compat::METADATA_CSUM | ro_compat::GDT_CSUM | ro_compat::BIGALLOC) != 0 {
        return Err(DnaError::unsupported("resize2fs: checksum/bigalloc filesystems are not supported"));
    }
    if sb.journal_inum != 0 {
        return Err(DnaError::unsupported("resize2fs: journaled filesystems are not supported"));
    }
    if sb.desc_size != 0 && sb.desc_size != 32 {
        return Err(DnaError::unsupported("resize2fs: only 32-byte group descriptors are supported"));
    }
    if sb.blocks_per_group == 0 || sb.inodes_per_group == 0 {
        return Err(DnaError::format("resize2fs: bad group geometry"));
    }
    let first = sb.first_data_block as u64;
    let bpg = sb.blocks_per_group as u64;
    let ipg = sb.inodes_per_group as u64;
    let inode_size = sb.inode_size_resolved() as u64;
    let blocks_old = sb.blocks_count();
    if blocks_old == 0 || blocks_old * bs > file_len + bs {
        if blocks_old == 0 { return Err(DnaError::format("resize2fs: zero block count")); }
    }
    let groups_old = ceil_div(blocks_old.saturating_sub(first), bpg).max(1);
    let itable_blocks = ceil_div(ipg * inode_size, bs);
    let gdt_blocks_old = ceil_div(groups_old * 32, bs).max(1);
    let gdt_start = first + 1;

    let mut descs: Vec<GroupDesc> = Vec::new();
    for g in 0..groups_old {
        let byte_off = g * 32;
        let blk = gdt_start + byte_off / bs;
        let off = (byte_off % bs) as usize;
        let mut buf = vec![0u8; 32];
        read_exact_at(&mut f, blk * bs + off as u64, &mut buf)?;
        descs.push(GroupDesc::parse(&buf, 32)?);
    }
    let layout = Layout {
        bs, first, bpg, ipg, inode_size,
        itable_blocks, gdt_blocks_old, descs,
    };

    let mut block_bitmaps: Vec<Vec<u8>> = Vec::new();
    let mut inode_bitmaps: Vec<Vec<u8>> = Vec::new();
    for g in 0..groups_old {
        block_bitmaps.push(read_block(&mut f, layout.descs[g as usize].block_bitmap, bs)?);
        inode_bitmaps.push(read_block(&mut f, layout.descs[g as usize].inode_bitmap, bs)?);
    }
    let bit = |bm: &[Vec<u8>], g: u64, b: u64| -> bool {
        bm[g as usize][(b / 8) as usize] >> (b % 8) & 1 == 1
    };

    let mut metadata_all: HashSet<u64> = HashSet::new();
    for g in 0..groups_old {
        for b in layout.metadata_blocks(g) { metadata_all.insert(b); }
    }
    let mut data_used: Vec<u64> = Vec::new();
    for g in 0..groups_old {
        let gs = layout.group_start(g);
        let ge = (gs + bpg).min(blocks_old);
        for b in gs..ge {
            if bit(&block_bitmaps, g, b - gs) && !metadata_all.contains(&b) {
                data_used.push(b);
            }
        }
    }
    let mut highest_used_inode_group: Option<u64> = None;
    for ino in 1..=sb.inodes_count {
        let idx = (ino - 1) as u64;
        let g = idx / ipg;
        let within = idx % ipg;
        if g < groups_old && bit(&inode_bitmaps, g, within) {
            highest_used_inode_group = Some(highest_used_inode_group.map_or(g, |h: u64| h.max(g)));
        }
    }

    let target: u64 = match new_blocks {
        Some(n) => {
            if n >= blocks_old {
                return Err(DnaError::invalid("resize2fs: target is not smaller than current size (grow not supported)"));
            }
            n
        }
        None => {
            let mut need_groups = highest_used_inode_group.map(|g| g + 1).unwrap_or(1);
            let highest_data = data_used.iter().max().copied();
            if let Some(hd) = highest_data {
                let g = if hd < first { 0 } else { (hd - first) / bpg };
                need_groups = need_groups.max(g + 1);
            }
            need_groups = need_groups.max(1);
            let mut t = layout.metadata_end(need_groups - 1);
            if let Some(hd) = highest_data { t = t.max(hd + 1); }
            t = t.max(first + 1);
            if t >= blocks_old { return Ok(blocks_old); }
            t
        }
    };
    if target <= first {
        return Err(DnaError::invalid("resize2fs: target size too small"));
    }
    let groups_retained = ceil_div(target - first, bpg).max(1);

    for g in 0..groups_retained {
        for b in layout.metadata_blocks(g) {
            if b >= target {
                return Err(DnaError::invalid(format!(
                    "resize2fs: target size {} cuts into metadata of group {} (block {})", target, g, b
                )));
            }
        }
    }
    if let Some(hg) = highest_used_inode_group {
        if hg >= groups_retained {
            return Err(DnaError::invalid("resize2fs: cannot shrink: used inodes in removed block groups"));
        }
    }

    let tail: Vec<u64> = data_used.iter().copied().filter(|&b| b >= target).collect();
    let mut free_blocks: Vec<u64> = Vec::new();
    for g in 0..groups_retained {
        let gs = layout.group_start(g);
        let ge = (gs + bpg).min(target);
        for b in gs..ge {
            if !bit(&block_bitmaps, g, b - gs) {
                free_blocks.push(b);
            }
        }
    }
    if tail.len() > free_blocks.len() {
        return Err(DnaError::invalid(format!(
            "resize2fs: cannot shrink to {} blocks: {} blocks beyond new size but only {} free blocks below it",
            target, tail.len(), free_blocks.len()
        )));
    }
    let mut mapping: BTreeMap<u64, u64> = BTreeMap::new();
    for (i, &old) in tail.iter().enumerate() {
        mapping.insert(old, free_blocks[i]);
    }
    let extra_pool: VecDeque<u64> = free_blocks.iter().skip(tail.len()).copied().collect();
    let target_used: HashSet<u64> = mapping.values().copied().collect();

    let mut ctx = Ctx {
        bs, target, mapping: mapping.clone(), extra_pool,
        target_used, visited_extent: HashSet::new(), visited_indirect: HashSet::new(),
    };

    for (&old, &new) in mapping.iter() {
        let data = read_block(&mut f, old, bs)?;
        write_block(&mut f, new, bs, &data)?;
    }

    for ino in 1..=sb.inodes_count {
        let idx = (ino - 1) as u64;
        let g = idx / ipg;
        let within = idx % ipg;
        if g >= groups_old || !bit(&inode_bitmaps, g, within) { continue; }
        let off = layout.inode_offset(ino);
        let mut raw = vec![0u8; inode_size as usize];
        read_exact_at(&mut f, off, &mut raw)?;
        let inode = Inode::parse(&raw)?;
        if inode.mode == 0 { continue; }
        if inode.flags & EXT4_INLINE_DATA_FL != 0 {
            return Err(DnaError::unsupported("resize2fs: inline-data inodes are not supported"));
        }
        if inode.flags & EXT4_EA_INODE_FL != 0 {
            return Err(DnaError::unsupported("resize2fs: EA-inode inodes are not supported"));
        }
        if inode.file_acl != 0 && inode.file_acl >= target {
            let nl = ctx.map_block(inode.file_acl)?;
            wr32(&mut raw, 104, nl as u32);
            wr16(&mut raw, 118, (nl >> 32) as u16);
        }
        let ftype = inode.mode & 0o170000;
        if inode.flags & EXT4_EXTENTS_FL != 0 {
            let hdr = ExtentHeader::parse(&inode.i_block)?;
            if hdr.magic != EXTENT_MAGIC {
                return Err(DnaError::format("resize2fs: bad extent header in inode"));
            }
            if hdr.depth == 0 {
                let mut exts = Vec::new();
                for i in 0..hdr.entries as usize {
                    let o = 12 + i * 12;
                    if o + 12 > 60 { break; }
                    exts.push(Extent::parse(&inode.i_block[o..o + 12])?);
                }
                let new_exts = ctx.transform_extents(&exts)?;
                if new_exts.len() <= 4 {
                    if new_exts != exts {
                        let nh = ExtentHeader { magic: EXTENT_MAGIC, entries: new_exts.len() as u16, max: 4, depth: 0, generation: hdr.generation };
                        raw[40..52].copy_from_slice(&nh.to_bytes());
                        for b in &mut raw[52..100] { *b = 0; }
                        for (i, e) in new_exts.iter().enumerate() {
                            raw[52 + i * 12..64 + i * 12].copy_from_slice(&e.to_bytes());
                        }
                    }
                } else {
                    let leaf_blk = ctx.extra_pool.pop_front().ok_or_else(|| {
                        DnaError::unsupported("resize2fs: root extent split needs a spare block for promotion")
                    })?;
                    ctx.target_used.insert(leaf_blk);
                    let per_leaf = ((bs as usize - 12) / 12) as u16;
                    if new_exts.len() > per_leaf as usize {
                        return Err(DnaError::unsupported("resize2fs: promoted extent leaf would overflow"));
                    }
                    let mut lb = vec![0u8; bs as usize];
                    let lh = ExtentHeader { magic: EXTENT_MAGIC, entries: new_exts.len() as u16, max: per_leaf, depth: 0, generation: 0 };
                    lb[0..12].copy_from_slice(&lh.to_bytes());
                    for (i, e) in new_exts.iter().enumerate() {
                        lb[12 + i * 12..24 + i * 12].copy_from_slice(&e.to_bytes());
                    }
                    write_block(&mut f, leaf_blk, bs, &lb)?;
                    let nh = ExtentHeader { magic: EXTENT_MAGIC, entries: 1, max: 4, depth: 1, generation: hdr.generation };
                    raw[40..52].copy_from_slice(&nh.to_bytes());
                    for b in &mut raw[52..100] { *b = 0; }
                    let ix = ExtentIdx { ei_block: new_exts[0].ee_block, ei_leaf_lo: leaf_blk as u32, ei_leaf_hi: (leaf_blk >> 32) as u16, ei_unused: 0 };
                    raw[52..64].copy_from_slice(&ix.to_bytes());
                }
            } else {
                for i in 0..hdr.entries as usize {
                    let o = 12 + i * 12;
                    if o + 12 > 60 { break; }
                    let eidx = ExtentIdx::parse(&inode.i_block[o..o + 12])?;
                    let leaf = eidx.leaf();
                    ctx.process_extent_node(leaf, &mut f)?;
                    if leaf >= target {
                        let nl = ctx.map_block(leaf)?;
                        let mut nidx = eidx.clone();
                        nidx.ei_leaf_lo = nl as u32;
                        nidx.ei_leaf_hi = (nl >> 32) as u16;
                        raw[40 + o..52 + o].copy_from_slice(&nidx.to_bytes());
                    }
                }
            }
        } else if inode.blocks != 0 && ftype != 0o020000 && ftype != 0o060000 {
            let mut ptrs: [u32; 15] = [0; 15];
            for i in 0..15 { ptrs[i] = rd32(&inode.i_block, i * 4); }
            for i in 0..12 {
                let v = ptrs[i] as u64;
                if v != 0 && v >= target {
                    let nl = ctx.map_block(v)?;
                    wr32(&mut raw, 40 + i * 4, nl as u32);
                }
            }
            if ptrs[12] != 0 {
                ctx.process_indirect(ptrs[12] as u64, 1, &mut f)?;
                if (ptrs[12] as u64) >= target {
                    wr32(&mut raw, 40 + 48, ctx.map_block(ptrs[12] as u64)? as u32);
                }
            }
            if ptrs[13] != 0 {
                ctx.process_indirect(ptrs[13] as u64, 2, &mut f)?;
                if (ptrs[13] as u64) >= target {
                    wr32(&mut raw, 40 + 52, ctx.map_block(ptrs[13] as u64)? as u32);
                }
            }
            if ptrs[14] != 0 {
                ctx.process_indirect(ptrs[14] as u64, 3, &mut f)?;
                if (ptrs[14] as u64) >= target {
                    wr32(&mut raw, 40 + 56, ctx.map_block(ptrs[14] as u64)? as u32);
                }
            }
        }
        write_at(&mut f, off, &raw)?;
    }

    let mut free_blocks_total: u64 = 0;
    let mut free_inodes_total: u64 = 0;
    let mut new_descs: Vec<GroupDesc> = Vec::new();
    for g in 0..groups_retained {
        let gs = layout.group_start(g);
        let mut bm = block_bitmaps[g as usize].clone();
        let gblocks = (target - gs).min(bpg);
        for b in 0..(bs * 8) {
            let blk = gs + b;
            let used = if blk < target {
                bit(&block_bitmaps, g, b) || ctx.target_used.contains(&blk)
            } else {
                true
            };
            if used { bm[(b / 8) as usize] |= 1u8 << (b % 8); }
            else { bm[(b / 8) as usize] &= !(1u8 << (b % 8)); }
        }
        let free_g = (0..gblocks).filter(|&b| bm[(b / 8) as usize] >> (b % 8) & 1 == 0).count() as u64;
        free_blocks_total += free_g;
        let free_i = (0..ipg).filter(|&b| inode_bitmaps[g as usize][(b / 8) as usize] >> (b % 8) & 1 == 0).count() as u64;
        free_inodes_total += free_i;
        let mut gd = layout.descs[g as usize].clone();
        gd.free_blocks_count = free_g;
        gd.free_inodes_count = free_i;
        let block_bitmap_blk = gd.block_bitmap;
        new_descs.push(gd);
        write_block(&mut f, block_bitmap_blk, bs, &bm)?;
    }

    let mut gdt_starts: Vec<u64> = vec![gdt_start];
    for g in 0..groups_retained {
        if has_super(g) {
            let s = layout.group_start(g) + 1;
            if !gdt_starts.contains(&s) { gdt_starts.push(s); }
        }
    }
    for &gs in &gdt_starts {
        for (i, gd) in new_descs.iter().enumerate() {
            let byte_off = i as u64 * 32;
            let blk = gs + byte_off / bs;
            let off = (byte_off % bs) as usize;
            write_at(&mut f, blk * bs + off as u64, &gd.to_bytes(32))?;
        }
    }

    let mut new_sb = sb.clone();
    new_sb.inodes_count = (groups_retained * ipg) as u32;
    new_sb.blocks_count_lo = target as u32;
    new_sb.blocks_count_hi = (target >> 32) as u32;
    new_sb.free_blocks_count_lo = free_blocks_total as u32;
    new_sb.free_blocks_count_hi = (free_blocks_total >> 32) as u32;
    new_sb.free_inodes_count = free_inodes_total as u32;
    let r_blocks = new_sb.r_blocks_count_lo as u64 | ((new_sb.r_blocks_count_hi as u64) << 32);
    if r_blocks >= target {
        new_sb.r_blocks_count_lo = 0;
        new_sb.r_blocks_count_hi = 0;
    }
    for g in 0..groups_retained {
        if !has_super(g) { continue; }
        let blk = layout.group_start(g);
        let mut s2 = new_sb.clone();
        s2.block_group_nr = g as u16;
        let bytes = s2.to_bytes();
        let sb_off = if bs == 1024 {
            if g == 0 { 1024 } else { blk * bs }
        } else {
            blk * bs + 1024
        };
        write_at(&mut f, sb_off, &bytes[..1024])?;
    }

    f.set_len(target * bs)?;
    f.flush()?;
    Ok(target)
}

pub fn resize2fs(image: &Path, new_blocks: Option<u64>) -> Result<u64> {
    shrink(image, new_blocks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ext4::reader::Ext4Reader;
    use crate::ext4::writer::{plan_blocks_needed, write_image, Geometry, WriteOptions};
    use crate::ext4::{compat, ro_compat, DirEntry as RawDirEntry, GroupDesc as GD, Superblock as SB};
    use std::fs;

    const BS: usize = 4096;

    fn put(b: &mut [u8], off: usize, data: &[u8]) { b[off..off + data.len()].copy_from_slice(data); }

    fn build_manual() -> Vec<u8> {
        let mut img = vec![0u8; 32 * BS];
        let sb = SB {
            inodes_count: 32, blocks_count_lo: 32, first_data_block: 0, log_block_size: 2,
            blocks_per_group: 32768, clusters_per_group: 32768, inodes_per_group: 32,
            magic: EXT4_SUPER_MAGIC, rev_level: 1, first_ino: 11, inode_size: 256,
            feature_compat: compat::EXT_ATTR,
            feature_incompat: incompat::FILETYPE | incompat::EXTENTS,
            feature_ro_compat: ro_compat::EXTRA_ISIZE, desc_size: 32,
            ..Default::default()
        };
        put(&mut img, 1024, &sb.to_bytes());
        let mut bb = vec![0u8; BS];
        for b in [0u64, 1, 2, 3, 4, 5, 6, 20] { bb[(b / 8) as usize] |= 1u8 << (b % 8); }
        put(&mut img, 2 * BS, &bb);
        let mut ib = vec![0u8; BS];
        for i in 0..3u64 { ib[(i / 8) as usize] |= 1u8 << (i % 8); }
        put(&mut img, 3 * BS, &ib);
        let gd = GD {
            block_bitmap: 2, inode_bitmap: 3, inode_table: 4,
            free_blocks_count: 24, free_inodes_count: 29, used_dirs_count: 1,
            ..Default::default()
        };
        put(&mut img, BS, &gd.to_bytes(32));
        let mut dir = vec![0u8; BS];
        let e1 = RawDirEntry { inode: 2, rec_len: 12, name_len: 1, file_type: 2, name: b".".to_vec() };
        put(&mut dir, 0, &e1.to_bytes(true));
        let e2 = RawDirEntry { inode: 2, rec_len: 12, name_len: 2, file_type: 2, name: b"..".to_vec() };
        put(&mut dir, 12, &e2.to_bytes(true));
        let e3 = RawDirEntry { inode: 3, rec_len: (BS - 24) as u16, name_len: 8, file_type: 1, name: b"tail.txt".to_vec() };
        put(&mut dir, 24, &e3.to_bytes(true));
        put(&mut img, 6 * BS, &dir);
        put(&mut img, 20 * BS, b"moved-tail-data!");
        let write_ino = |img: &mut Vec<u8>, ino: u32, inode: &Inode| {
            let off = 4 * BS + ((ino - 1) as usize) * 256;
            put(img, off, &inode.to_bytes(256));
        };
        let mut root = Inode::default();
        root.mode = 0o040755; root.size = BS as u64; root.links_count = 2;
        root.flags = EXT4_EXTENTS_FL; root.blocks = 8; root.extra_isize = 32;
        let hdr = ExtentHeader { magic: EXTENT_MAGIC, entries: 1, max: 4, depth: 0, generation: 0 };
        root.i_block[0..12].copy_from_slice(&hdr.to_bytes());
        let ex = Extent { ee_block: 0, ee_len: 1, ee_start_hi: 0, ee_start_lo: 6 };
        root.i_block[12..24].copy_from_slice(&ex.to_bytes());
        write_ino(&mut img, 2, &root);
        let mut file = Inode::default();
        file.mode = 0o100644; file.size = 16; file.links_count = 1;
        file.flags = EXT4_EXTENTS_FL; file.blocks = 8; file.extra_isize = 32;
        file.i_block[0..12].copy_from_slice(&hdr.to_bytes());
        let ex2 = Extent { ee_block: 0, ee_len: 1, ee_start_hi: 0, ee_start_lo: 20 };
        file.i_block[12..24].copy_from_slice(&ex2.to_bytes());
        write_ino(&mut img, 3, &file);
        img
    }

    #[test]
    fn explicit_shrink_moves_tail_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("manual.img");
        fs::write(&path, build_manual()).unwrap();
        let n = shrink(&path, Some(16)).unwrap();
        assert_eq!(n, 16);
        assert_eq!(fs::metadata(&path).unwrap().len(), 16 * BS as u64);
        let r = Ext4Reader::open(&path).unwrap();
        assert_eq!(r.superblock().blocks_count(), 16);
        let inode = r.read_inode(3).unwrap();
        assert_eq!(r.read_all_ino(3, &inode).unwrap(), b"moved-tail-data!");
        let root = r.read_inode(2).unwrap();
        let ents = r.read_dir_ino(2, &root).unwrap();
        assert!(ents.iter().any(|e| e.name == "tail.txt" && e.inode == 3));
    }

    #[test]
    fn shrink_below_used_without_free_space_fails_and_preserves() {
        // Blocks 0..=6 are used (metadata 0..=5, root dir data 6) and the
        // file data block is at 20. Shrinking to 7 blocks leaves no free
        // block below the new size to relocate block 20 into, so it must
        // fail before modifying the image. (Target 8 would leave block 7
        // free and correctly succeed.)
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("manual2.img");
        fs::write(&path, build_manual()).unwrap();
        assert!(shrink(&path, Some(7)).is_err());
        let r = Ext4Reader::open(&path).unwrap();
        let inode = r.read_inode(3).unwrap();
        assert_eq!(r.read_all_ino(3, &inode).unwrap(), b"moved-tail-data!");
    }

    fn scan_opts() -> crate::fstree::ScanOptions {
        crate::fstree::ScanOptions {
            mount_point: "/".to_string(), fs_config: None, file_contexts: None,
            timestamp: Some(1700000000), preserve_mtime: false, all_root: true,
            force_uid: None, force_gid: None, uid_offset: 0, gid_offset: 0,
            exclude_paths: Vec::new(), exclude_regex: Vec::new(),
        }
    }
    fn options(blocks: u64) -> WriteOptions {
        WriteOptions {
            geometry: Geometry { block_size: 4096, blocks_count: blocks, inode_size: 256, inodes_count: None, inode_ratio: 16384, reserved_percent: 0.0 },
            label: "test".to_string(), last_mounted: "/".to_string(),
            uuid: [7u8; 16], hash_seed: [3u8; 16], timestamp: 1700000000,
            share_dup: false, lost_found_mode: 0o700, lost_found_uid: 0, lost_found_gid: 0,
            lost_found_xattrs: Vec::new(),
        }
    }
    fn find(reader: &Ext4Reader, dir_ino: u32, name: &str) -> u32 {
        let inode = reader.read_inode(dir_ino).unwrap();
        for e in reader.read_dir_ino(dir_ino, &inode).unwrap() {
            if e.name == name { return e.inode; }
        }
        panic!("{} not found", name);
    }
    fn check_contents(img: &Path) {
        let r = Ext4Reader::open(img).unwrap();
        let ino = find(&r, 2, "big.bin");
        let inode = r.read_inode(ino).unwrap();
        let data = r.read_all_ino(ino, &inode).unwrap();
        assert_eq!(data.len(), 1024 * 1024);
        assert_eq!(&data[4096..4100], &[80, 81, 82, 83]);
        let dino = find(&r, 2, "dir");
        let iino = find(&r, dino, "inner.txt");
        let ii = r.read_inode(iino).unwrap();
        assert_eq!(r.read_all_ino(iino, &ii).unwrap(), b"inner");
        let sb = r.superblock().clone();
        let groups = ((sb.blocks_count() - sb.first_data_block as u64) + sb.blocks_per_group as u64 - 1) / sb.blocks_per_group as u64;
        let raw = fs::read(img).unwrap();
        let mut fb = 0u64; let mut fi = 0u64;
        for g in 0..groups {
            let gd = GD::parse(&raw[BS + g as usize * 32..], 32).unwrap();
            fb += gd.free_blocks_count; fi += gd.free_inodes_count;
        }
        let sb_fb = sb.free_blocks_count_lo as u64 | ((sb.free_blocks_count_hi as u64) << 32);
        assert_eq!(fb, sb_fb, "free blocks mismatch");
        assert_eq!(fi, sb.free_inodes_count as u64, "free inodes mismatch");
        assert_eq!(sb.inodes_count as u64, groups * sb.inodes_per_group as u64);
    }

    #[test]
    fn writer_image_shrink_min_and_explicit_then_extract() {
        let td = tempfile::tempdir().unwrap();
        let root = td.path();
        fs::create_dir(root.join("dir")).unwrap();
        fs::write(root.join("dir/inner.txt"), b"inner").unwrap();
        let mut big = vec![0u8; 1024 * 1024];
        for i in 0..big.len() { big[i] = (i % 251) as u8; }
        fs::write(root.join("big.bin"), &big).unwrap();
        let (tree, _rep) = crate::fstree::scan(root, &scan_opts()).unwrap();
        let blocks = plan_blocks_needed(&tree, 4096, 256) + 512;
        let img_dir = tempfile::tempdir().unwrap();

        let img1 = img_dir.path().join("explicit.img");
        write_image(&tree, &img1, &options(blocks)).unwrap();
        let target = blocks - 100;
        assert_eq!(shrink(&img1, Some(target)).unwrap(), target);
        assert_eq!(fs::metadata(&img1).unwrap().len(), target * 4096);
        check_contents(&img1);
        let out1 = img_dir.path().join("out1");
        crate::ext4::extract::extract(&img1, &out1).unwrap();
        let mut root1 = None;
        for e in fs::read_dir(&out1).unwrap() {
            let e = e.unwrap();
            if e.file_name() != "config" { root1 = Some(e.path()); }
        }
        let root1 = root1.unwrap();
        assert_eq!(fs::read(root1.join("big.bin")).unwrap(), big);
        assert_eq!(fs::read(root1.join("dir/inner.txt")).unwrap(), b"inner");

        let img2 = img_dir.path().join("min.img");
        write_image(&tree, &img2, &options(blocks)).unwrap();
        let n = shrink(&img2, None).unwrap();
        assert!(n < blocks, "-M did not shrink: {} vs {}", n, blocks);
        assert_eq!(fs::metadata(&img2).unwrap().len(), n * 4096);
        check_contents(&img2);
        let out2 = img_dir.path().join("out2");
        crate::ext4::extract::extract(&img2, &out2).unwrap();
        let mut root2 = None;
        for e in fs::read_dir(&out2).unwrap() {
            let e = e.unwrap();
            if e.file_name() != "config" { root2 = Some(e.path()); }
        }
        let root2 = root2.unwrap();
        assert_eq!(fs::read(root2.join("big.bin")).unwrap(), big);
        assert_eq!(fs::read(root2.join("dir/inner.txt")).unwrap(), b"inner");
    }
}
