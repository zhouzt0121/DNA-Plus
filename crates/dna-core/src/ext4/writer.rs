use std::collections::HashMap;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::ext4::{
    compat, incompat, ro_compat, DirEntry as OnDiskDirEntry, Extent, ExtentHeader, ExtentIdx,
    GroupDesc, Inode, Superblock, XattrEntry, XattrHeader, EXT4_EXTENTS_FL, EXTENT_MAGIC,
    EXT4_SUPER_MAGIC, XATTR_MAGIC,
};
use crate::{DnaError, Result};

#[derive(Debug, Clone)]
pub struct Geometry {
    pub block_size: u32,
    pub blocks_count: u64,
    pub inode_size: u16,
    pub inodes_count: Option<u32>,
    pub inode_ratio: u32,
    pub reserved_percent: f64,
}

#[derive(Debug, Clone)]
pub struct WriteOptions {
    pub geometry: Geometry,
    pub label: String,
    pub last_mounted: String,
    pub uuid: [u8; 16],
    pub hash_seed: [u8; 16],
    pub timestamp: u64,
    pub share_dup: bool,
    pub lost_found_mode: u32,
    pub lost_found_uid: u32,
    pub lost_found_gid: u32,
    pub lost_found_xattrs: Vec<(String, Vec<u8>)>,
}

#[derive(Debug, Clone)]
pub struct WriteStats {
    pub inodes_used: u32,
    pub inodes_count: u32,
    pub blocks_used: u64,
    pub blocks_count: u64,
    pub groups: u32,
    pub backup_superblocks: Vec<u64>,
}

const ERR_ALLOC: &str = "Could not allocate block in ext2 filesystem while populating file system";

fn type_of(mode: u32) -> u32 {
    mode & 0o170000
}
fn is_pow(n: u64, p: u64) -> bool {
    if n == 0 {
        return false;
    }
    let mut v = 1u64;
    while v < n {
        v = v.saturating_mul(p);
    }
    v == n
}
fn has_super(g: u64) -> bool {
    g == 0 || g == 1 || is_pow(g, 3) || is_pow(g, 5) || is_pow(g, 7)
}
fn align8(x: usize) -> usize {
    (x + 7) & !7
}
fn align4(x: usize) -> usize {
    (x + 3) & !3
}
fn ceil_div(a: u64, b: u64) -> u64 {
    if b == 0 {
        return 0;
    }
    a.div_ceil(b)
}

fn read_node_bytes(tree: &crate::fstree::Tree, idx: usize) -> Vec<u8> {
    let n = &tree.nodes[idx];
    if let Some(d) = &n.data {
        return d.clone();
    }
    if let Some(src) = &n.src {
        if type_of(tree.full_type_mode(idx)) == 0o120000 {
            if let Ok(t) = std::fs::read_link(src) {
                #[cfg(unix)]
                {
                    use std::os::unix::ffi::OsStrExt;
                    return t.as_os_str().as_bytes().to_vec();
                }
                #[cfg(not(unix))]
                return t.to_string_lossy().into_owned().into_bytes();
            }
        }
        if let Ok(d) = std::fs::read(src) {
            return d;
        }
    }
    Vec::new()
}

fn symlink_target(tree: &crate::fstree::Tree, idx: usize) -> Vec<u8> {
    let n = &tree.nodes[idx];
    if let crate::fstree::Kind::Symlink(target) = &n.kind {
        return target.clone();
    }
    if let Some(d) = &n.data {
        // data for a symlink, if present, is normally the target
        if !d.is_empty() {
            return d.clone();
        }
    }
    if let Some(src) = &n.src {
        if let Ok(t) = std::fs::read_link(src) {
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                return t.as_os_str().as_bytes().to_vec();
            }
            #[cfg(not(unix))]
            return t.to_string_lossy().into_owned().into_bytes();
        }
    }
    Vec::new()
}

fn rdev_of(tree: &crate::fstree::Tree, idx: usize) -> u64 {
    let n = &tree.nodes[idx];
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Some(src) = &n.src {
            if let Ok(m) = std::fs::symlink_metadata(src) {
                return m.rdev();
            }
        }
    }
    let _ = tree;
    0
}

pub fn plan_blocks_needed(tree: &crate::fstree::Tree, block_size: u32, inode_size: u16) -> u64 {
    let bs = if block_size == 0 { 4096 } else { block_size as u64 };
    let mut data: u64 = 0;
    for i in 0..tree.nodes.len() {
        let mode = tree.full_type_mode(i);
        match type_of(mode) {
            0o100000 => {
                let sz = tree.nodes[i].size;
                let sz = if sz == 0 && tree.nodes[i].data.is_none() {
                    // fall back to src length if cheap
                    tree.nodes[i]
                        .src
                        .as_ref()
                        .and_then(|p| std::fs::metadata(p).ok())
                        .map(|m| m.len())
                        .unwrap_or(0)
                } else {
                    sz
                };
                data += ceil_div(sz, bs);
                // extent index / EA slack
                data += ceil_div(sz, bs) / 1024 + 1;
            }
            0o040000 => {
                let mut bytes: u64 = 16;
                for &c in &tree.nodes[i].children {
                    bytes += align8(8 + tree.nodes[c].name.len()) as u64;
                }
                data += ceil_div(bytes.max(bs), bs) + 1;
            }
            0o120000 => {
                if symlink_target(tree, i).len() >= 60 {
                    data += 1;
                }
            }
            _ => {}
        }
        if !tree.nodes[i].xattrs.is_empty() {
            data += 1;
        }
    }
    data += ceil_div(16384, bs) + 1; // lost+found
    // metadata estimate, iterated
    let bpg = 8 * bs;
    let isz = if inode_size == 0 { 256 } else { inode_size as u64 };
    let mut total = data + 64;
    for _ in 0..3 {
        let groups = ceil_div(total, bpg).max(1);
        let gdt_blocks = ceil_div(groups * 32, bs).max(1);
        let inodes_est = (total * bs / 16384).max(64);
        let ipg = ceil_div(inodes_est, groups);
        let itable = ceil_div(ipg * isz, bs);
        let meta = groups * (1 + gdt_blocks + 2 + itable);
        total = data + meta + 64;
    }
    ((total as f64) * 1.1) as u64 + 64
}

// ---------- xattrs ----------
fn xattr_index_name(full: &str) -> (u8, Vec<u8>) {
    let map: [(&str, u8); 4] = [
        ("user.", 1),
        ("trusted.", 4),
        ("security.", 5),
        ("system.", 6),
    ];
    for (pfx, idx) in map {
        if let Some(rest) = full.strip_prefix(pfx) {
            return (idx, rest.as_bytes().to_vec());
        }
    }
    (5, full.as_bytes().to_vec())
}

fn xattr_hash(name: &[u8], mut hash: u32) -> u32 {
    for &c in name {
        hash = (hash << 4) ^ (hash >> 28) ^ (c as u32);
    }
    hash
}

#[derive(Clone)]
struct XattrItem {
    index: u8,
    name: Vec<u8>,
    value: Vec<u8>,
}

fn prepare_xattrs(raw: &[(String, Vec<u8>)]) -> Vec<XattrItem> {
    let mut v: Vec<XattrItem> = Vec::new();
    for (k, val) in raw {
        let (index, name) = xattr_index_name(k);
        v.push(XattrItem {
            index,
            name,
            value: val.clone(),
        });
    }
    v.sort_by(|a, b| {
        a.index
            .cmp(&b.index)
            .then(a.name.len().cmp(&b.name.len()))
            .then(a.name.cmp(&b.name))
    });
    v.dedup_by(|a, b| a.index == b.index && a.name == b.name);
    v
}

/// Build the entry+value area. `base` is offset of area start within the
/// containing buffer (inode or EA block), `total` its length.
/// Returns None if it does not fit.
fn build_xattr_area(items: &[XattrItem], base: usize, total: usize, ea_block: bool) -> Option<Vec<u8>> {
    let header_len = if ea_block { 32 } else { 4 };
    let mut entries_len = 0usize;
    let mut values_len = 0usize;
    for it in items {
        entries_len += align4(16 + it.name.len());
        values_len += align4(it.value.len());
    }
    if base + header_len + entries_len + values_len > total {
        return None;
    }
    let mut buf = vec![0u8; total - base];
    if ea_block {
        // header patched later (refcount/hash)
        buf[0..4].copy_from_slice(&XATTR_MAGIC.to_le_bytes());
    } else {
        buf[0..4].copy_from_slice(&XATTR_MAGIC.to_le_bytes());
    }
    let mut eoff = header_len;
    let mut voff = (total - base) - values_len;
    // values are placed from the end backwards in entry order; compute offsets first
    let mut offsets: Vec<usize> = Vec::new();
    let mut cur = voff;
    for it in items {
        offsets.push(cur);
        cur += align4(it.value.len());
    }
    let _ = &mut voff;
    for (i, it) in items.iter().enumerate() {
        let mut e = XattrEntry {
            name_len: it.name.len() as u8,
            name_index: it.index,
            value_offs: (base + offsets[i]) as u16,
            value_inum: 0,
            value_size: it.value.len() as u32,
            hash: xattr_hash(&it.name, 0),
            name: it.name.clone(),
        };
        if ea_block {
            // value_offs in EA block is relative to block start (base==0 here)
            e.value_offs = offsets[i] as u16;
        }
        let bytes = e.to_bytes();
        buf[eoff..eoff + bytes.len()].copy_from_slice(&bytes);
        buf[offsets[i]..offsets[i] + it.value.len()].copy_from_slice(&it.value);
        eoff += align4(16 + it.name.len());
    }
    Some(buf)
}

fn ea_block_hash(items: &[XattrItem]) -> u32 {
    let mut h: u32 = 0;
    for it in items {
        h = xattr_hash(&it.name, h);
    }
    h
}

// ---------- allocator ----------
struct Allocator {
    block_size: u32,
    first_data_block: u64,
    blocks_count: u64,
    groups: u64,
    blocks_per_group: u64,
    block_bitmaps: Vec<Vec<u8>>,
    cursor: u64,
}

impl Allocator {
    fn group_of(&self, blk: u64) -> usize {
        if blk < self.first_data_block {
            return 0;
        }
        ((blk - self.first_data_block) / self.blocks_per_group) as usize
    }
    fn group_start(&self, g: usize) -> u64 {
        self.first_data_block + g as u64 * self.blocks_per_group
    }
    fn group_blocks(&self, g: usize) -> u64 {
        let start = self.group_start(g);
        if start >= self.blocks_count {
            0
        } else {
            (self.blocks_count - start).min(self.blocks_per_group)
        }
    }
    fn mark_used(&mut self, blk: u64) {
        if blk < self.first_data_block || blk >= self.blocks_count {
            return;
        }
        let g = self.group_of(blk);
        if g >= self.block_bitmaps.len() {
            return;
        }
        let bit = (blk - self.group_start(g)) as usize;
        self.block_bitmaps[g][bit / 8] |= 1u8 << (bit % 8);
    }
    fn is_used(&self, blk: u64) -> bool {
        let g = self.group_of(blk);
        let bit = (blk - self.group_start(g)) as usize;
        self.block_bitmaps[g][bit / 8] >> (bit % 8) & 1 == 1
    }
    fn alloc(&mut self) -> Result<u64> {
        let mut blk = self.cursor.max(self.first_data_block);
        while blk < self.blocks_count {
            if !self.is_used(blk) {
                self.mark_used(blk);
                self.cursor = blk + 1;
                return Ok(blk);
            }
            blk += 1;
        }
        Err(DnaError::other(ERR_ALLOC))
    }
}

struct PendingWrite {
    block: u64,
    data: Vec<u8>,
}

// extent helpers
#[derive(Clone, Copy)]
struct Run {
    logical: u32,
    phys: u64,
    len: u32,
}

fn coalesce(mut blocks: Vec<(u32, u64)>) -> Vec<Run> {
    blocks.sort_by_key(|b| b.0);
    let mut runs: Vec<Run> = Vec::new();
    for (log, phys) in blocks {
        if let Some(last) = runs.last_mut() {
            if last.logical + last.len == log && last.phys + last.len as u64 == phys && last.len < 32768 {
                last.len += 1;
                continue;
            }
        }
        runs.push(Run { logical: log, phys, len: 1 });
    }
    // split >32768 (coalesce already caps)
    runs
}

struct Ctx<'a> {
    bs: u32,
    alloc: &'a mut Allocator,
    writes: &'a mut Vec<PendingWrite>,
    per_leaf: u32,
}

impl<'a> Ctx<'a> {
    fn cap(&self, depth: u32) -> u64 {
        // extents capacity of a node at `depth` (excluding root fanout limit)
        let mut c = self.per_leaf as u64;
        for _ in 0..depth {
            c *= self.per_leaf as u64;
        }
        c
    }
    fn build_subtree(&mut self, extents: &[Run], depth: u32) -> Result<u64> {
        let blk = self.alloc.alloc()?;
        let mut buf = vec![0u8; self.bs as usize];
        if depth == 0 {
            let hdr = ExtentHeader {
                magic: EXTENT_MAGIC,
                entries: extents.len() as u16,
                max: self.per_leaf as u16,
                depth: 0,
                generation: 0,
            };
            buf[0..12].copy_from_slice(&hdr.to_bytes());
            for (i, e) in extents.iter().enumerate() {
                let ex = Extent {
                    ee_block: e.logical,
                    ee_len: e.len as u16,
                    ee_start_hi: (e.phys >> 32) as u16,
                    ee_start_lo: e.phys as u32,
                };
                buf[12 + i * 12..24 + i * 12].copy_from_slice(&ex.to_bytes());
            }
        } else {
            let chunk = self.cap(depth - 1) as usize;
            let mut idxs: Vec<ExtentIdx> = Vec::new();
            for ch in extents.chunks(chunk.max(1)) {
                let child = self.build_subtree(ch, depth - 1)?;
                idxs.push(ExtentIdx {
                    ei_block: ch[0].logical,
                    ei_leaf_lo: child as u32,
                    ei_leaf_hi: (child >> 32) as u16,
                    ei_unused: 0,
                });
            }
            let hdr = ExtentHeader {
                magic: EXTENT_MAGIC,
                entries: idxs.len() as u16,
                max: self.per_leaf as u16,
                depth: depth as u16,
                generation: 0,
            };
            buf[0..12].copy_from_slice(&hdr.to_bytes());
            for (i, ix) in idxs.iter().enumerate() {
                buf[12 + i * 12..24 + i * 12].copy_from_slice(&ix.to_bytes());
            }
        }
        self.writes.push(PendingWrite { block: blk, data: buf });
        Ok(blk)
    }
    /// Returns (i_block bytes, index_blocks_count)
    fn build_root_extents(&mut self, runs: &[Run]) -> Result<([u8; 60], u64)> {
        let mut ib = [0u8; 60];
        if runs.is_empty() {
            let hdr = ExtentHeader { magic: EXTENT_MAGIC, entries: 0, max: 4, depth: 0, generation: 0 };
            ib[0..12].copy_from_slice(&hdr.to_bytes());
            return Ok((ib, 0));
        }
        if runs.len() <= 4 {
            let hdr = ExtentHeader { magic: EXTENT_MAGIC, entries: runs.len() as u16, max: 4, depth: 0, generation: 0 };
            ib[0..12].copy_from_slice(&hdr.to_bytes());
            for (i, e) in runs.iter().enumerate() {
                let ex = Extent {
                    ee_block: e.logical,
                    ee_len: e.len as u16,
                    ee_start_hi: (e.phys >> 32) as u16,
                    ee_start_lo: e.phys as u32,
                };
                ib[12 + i * 12..24 + i * 12].copy_from_slice(&ex.to_bytes());
            }
            return Ok((ib, 0));
        }
        // choose depth: smallest d>=1 with runs <= 4*cap(d-1)
        let mut depth = 1u32;
        loop {
            let cap = 4u64.saturating_mul(self.cap(depth - 1));
            if (runs.len() as u64) <= cap || depth >= 5 {
                break;
            }
            depth += 1;
        }
        let before = self.writes.len();
        // count index blocks allocated during subtree builds: every pending
        // write added by build_subtree is one index/leaf block.
        let chunk = self.cap(depth - 1) as usize;
        let mut idxs: Vec<ExtentIdx> = Vec::new();
        for ch in runs.chunks(chunk.max(1)) {
            let child = self.build_subtree(ch, depth - 1)?;
            idxs.push(ExtentIdx {
                ei_block: ch[0].logical,
                ei_leaf_lo: child as u32,
                ei_leaf_hi: (child >> 32) as u16,
                ei_unused: 0,
            });
        }
        let idx_blocks = (self.writes.len() - before) as u64;
        let hdr = ExtentHeader {
            magic: EXTENT_MAGIC,
            entries: idxs.len() as u16,
            max: 4,
            depth: depth as u16,
            generation: 0,
        };
        ib[0..12].copy_from_slice(&hdr.to_bytes());
        for (i, ix) in idxs.iter().enumerate() {
            ib[12 + i * 12..24 + i * 12].copy_from_slice(&ix.to_bytes());
        }
        Ok((ib, idx_blocks))
    }
}

fn file_type_of(mode: u32) -> u8 {
    match type_of(mode) {
        0o100000 => crate::ext4::DT_REG,
        0o040000 => crate::ext4::DT_DIR,
        0o020000 => crate::ext4::DT_CHR,
        0o060000 => crate::ext4::DT_BLK,
        0o010000 => crate::ext4::DT_FIFO,
        0o140000 => crate::ext4::DT_SOCK,
        0o120000 => crate::ext4::DT_LNK,
        _ => crate::ext4::DT_UNKNOWN,
    }
}

fn encode_rdev(major: u64, minor: u64, ib: &mut [u8; 60]) {
    if major < 256 && minor < 256 {
        let v = ((major as u32) << 8) | minor as u32;
        ib[0..4].copy_from_slice(&v.to_le_bytes());
    } else {
        let v: u32 = (((major & 0xfff) as u32) << 20) | ((minor & 0xfffff) as u32);
        ib[4..8].copy_from_slice(&v.to_le_bytes());
    }
}
fn decode_major_minor(rdev: u64) -> (u64, u64) {
    let major = ((rdev >> 8) & 0xfff) | ((rdev >> 32) & !0xfffu64);
    let minor = (rdev & 0xff) | ((rdev >> 12) & !0xffu64);
    (major, minor)
}

pub fn write_image(tree: &crate::fstree::Tree, out: &Path, o: &WriteOptions) -> Result<WriteStats> {
    let bs = o.geometry.block_size;
    if bs != 1024 && bs != 2048 && bs != 4096 {
        return Err(DnaError::invalid(format!("invalid block size {}", bs)));
    }
    let inode_size: u16 = if o.geometry.inode_size == 0 { 256 } else { o.geometry.inode_size };
    if inode_size < 128 || (inode_size as u32) % 4 != 0 {
        return Err(DnaError::invalid(format!("invalid inode size {}", inode_size)));
    }
    let first_data_block: u64 = if bs == 1024 { 1 } else { 0 };
    let mut blocks_count = o.geometry.blocks_count;
    if blocks_count == 0 {
        blocks_count = plan_blocks_needed(tree, bs, inode_size);
    }
    let blocks_per_group: u64 = 8 * bs as u64;
    let log_bs = match bs {
        1024 => 0,
        2048 => 1,
        _ => 2,
    };

    // ---- inode mapping ----
    let walk = tree.walk();
    let root_idx = {
        let r = tree.root();
        tree.nodes.iter().position(|n| std::ptr::eq(n, r)).unwrap_or(0)
    };
    // lost+found child of root?
    let mut lostfound_idx: Option<usize> = None;
    for &c in &tree.nodes[root_idx].children {
        if tree.nodes[c].name == b"lost+found" {
            lostfound_idx = Some(c);
            break;
        }
    }
    let mut ino_of: HashMap<usize, u32> = HashMap::new();
    ino_of.insert(root_idx, 2);
    if let Some(lf) = lostfound_idx {
        ino_of.insert(lf, 11);
    }
    let mut next_ino: u32 = 12;
    // resolve hardlink target recursively
    fn resolve(tree: &crate::fstree::Tree, mut i: usize) -> usize {
        let mut guard = 0;
        while let Some(t) = tree.nodes[i].link_target {
            i = t;
            guard += 1;
            if guard > 10000 {
                break;
            }
        }
        i
    }
    for &idx in &walk {
        if idx == root_idx {
            continue;
        }
        if ino_of.contains_key(&idx) {
            continue;
        }
        let canon = resolve(tree, idx);
        if canon == idx {
            ino_of.insert(idx, next_ino);
            next_ino += 1;
        } else {
            // target may not be assigned yet if walk order differs; assign target now
            if let Some(&tino) = ino_of.get(&canon) {
                ino_of.insert(idx, tino);
            } else if canon == root_idx {
                ino_of.insert(idx, 2);
            } else if Some(canon) == lostfound_idx {
                ino_of.insert(idx, 11);
            } else {
                ino_of.insert(canon, next_ino);
                ino_of.insert(idx, next_ino);
                next_ino += 1;
            }
        }
    }
    // any nodes not in walk (defensive)
    for i in 0..tree.nodes.len() {
        if !ino_of.contains_key(&i) {
            let canon = resolve(tree, i);
            if let Some(&t) = ino_of.get(&canon) {
                ino_of.insert(i, t);
            } else {
                ino_of.insert(canon, next_ino);
                ino_of.insert(i, next_ino);
                next_ino += 1;
            }
        }
    }
    let needed_inodes: u32 = next_ino.max(12); // inodes 1..needed-1 used at least
    let used_inodes_total: u32 = needed_inodes; // 1..=needed-1 plus? next_ino is first free, used = next_ino (since ino numbers start 1) but reserved gaps counted; actually used count = (next_ino-1) if contiguous from1. Our assignments are contiguous 1..next_ino-1 except 2 and 11 etc all filled. So used = next_ino-1... plus if lostfound synthetic inode 11 counted. Assignments already include 11 if present; if absent 11 is reserved used anyway.
    let used_inodes_total = used_inodes_total - 1; // count of inode numbers 1..next_ino-1 ; if synthetic lf, 11 within that range because next_ino>=12
    let _ = used_inodes_total;

    // ---- geometry ----
    // trim a too-small last group
    let mut groups = ceil_div(blocks_count.saturating_sub(first_data_block), blocks_per_group).max(1);
    {
        let last_start = first_data_block + (groups - 1) * blocks_per_group;
        let last_len = blocks_count.saturating_sub(last_start);
        if groups > 1 && last_len < 64 + 16 {
            // drop last group
            blocks_count = last_start;
            groups = ceil_div(blocks_count.saturating_sub(first_data_block), blocks_per_group).max(1);
        }
    }
    let gdt_blocks = ceil_div(groups * 32, bs as u64).max(1);
    let ratio = if o.geometry.inode_ratio == 0 { 16384 } else { o.geometry.inode_ratio };
    let mut desired_inodes: u64 = match o.geometry.inodes_count {
        Some(n) => n as u64,
        None => (blocks_count * bs as u64) / ratio as u64,
    };
    desired_inodes = desired_inodes.max(needed_inodes as u64).max(64);
    let mut ipg: u64 = ceil_div(desired_inodes, groups);
    let compute_itable = |ipg_: u64| -> u64 { ceil_div(ipg_ * inode_size as u64, bs as u64) };
    // round up so itable fills whole blocks, multiple of 8, cap bs*8
    loop {
        let it = compute_itable(ipg);
        let rounded = it * bs as u64 / inode_size as u64;
        if rounded != ipg {
            ipg = rounded;
        }
        if ipg % 8 != 0 {
            ipg += 8 - (ipg % 8);
            continue;
        }
        break;
    }
    let max_ipg = 8 * bs as u64;
    if ipg > max_ipg {
        ipg = max_ipg;
        // round down to whole itable blocks multiple of 8 if needed
        let it = compute_itable(ipg);
        ipg = it * bs as u64 / inode_size as u64;
        if ipg % 8 != 0 {
            ipg -= ipg % 8;
        }
    }
    // ensure capacity
    while groups * ipg < needed_inodes as u64 {
        ipg += 8;
        let it = compute_itable(ipg);
        let r = it * bs as u64 / inode_size as u64;
        if r > ipg {
            ipg = r;
        }
        if ipg > max_ipg {
            // need more groups capacity: cannot; fail as not fit
            return Err(DnaError::other(ERR_ALLOC));
        }
    }
    let ipg_u32 = ipg as u32;
    let inodes_count_u = (groups * ipg) as u32;
    let itable_blocks = compute_itable(ipg);

    // group starts
    let group_start = |g: u64| -> u64 { first_data_block + g * blocks_per_group };
    let group_blocks = |g: u64| -> u64 {
        let s = group_start(g);
        if s >= blocks_count { 0 } else { (blocks_count - s).min(blocks_per_group) }
    };

    // ---- allocator with metadata reserved ----
    let mut alloc = Allocator {
        block_size: bs,
        first_data_block,
        blocks_count,
        groups,
        blocks_per_group,
        block_bitmaps: vec![vec![0u8; bs as usize]; groups as usize],
        cursor: first_data_block,
    };
    struct GroupLayout {
        sb_block: Option<u64>,
        gdt_start: Option<u64>,
        block_bitmap: u64,
        inode_bitmap: u64,
        inode_table: u64,
    }
    let mut layouts: Vec<GroupLayout> = Vec::new();
    let mut backup_superblocks: Vec<u64> = Vec::new();
    for g in 0..groups {
        let start = group_start(g);
        let mut cur = start;
        let mut sb_block = None;
        let mut gdt_start = None;
        if has_super(g) {
            sb_block = Some(cur);
            backup_superblocks.push(start);
            cur += 1;
            gdt_start = Some(cur);
            cur += gdt_blocks;
        }
        let bb = cur;
        cur += 1;
        let ib = cur;
        cur += 1;
        let it = cur;
        cur += itable_blocks;
        let _ = cur;
        layouts.push(GroupLayout { sb_block, gdt_start, block_bitmap: bb, inode_bitmap: ib, inode_table: it });
    }
    for (g, l) in layouts.iter().enumerate() {
        let _ = g;
        if let Some(sb) = l.sb_block {
            for b in sb..sb + 1 + gdt_blocks {
                alloc.mark_used(b);
            }
        }
        alloc.mark_used(l.block_bitmap);
        alloc.mark_used(l.inode_bitmap);
        for b in l.inode_table..l.inode_table + itable_blocks {
            alloc.mark_used(b);
        }
    }
    // check metadata fits in each group
    for g in 0..groups {
        let end_meta = layouts[g as usize].inode_table + itable_blocks;
        if end_meta > group_start(g) + group_blocks(g) && group_blocks(g) > 0 {
            // metadata exceeds group (tiny last group already trimmed, but be safe)
            if g == groups - 1 && groups > 1 {
                return Err(DnaError::other(ERR_ALLOC));
            }
        }
    }

    let mut writes: Vec<PendingWrite> = Vec::new();
    let per_leaf = ((bs as usize - 12) / 12) as u32;
    let mut shared_any = false;

    // inode bitmaps
    let mut inode_bitmaps: Vec<Vec<u8>> = vec![vec![0u8; bs as usize]; groups as usize];
    let mut mark_inode = |bitmaps: &mut Vec<Vec<u8>>, ino: u32| {
        let idx = (ino - 1) as usize;
        let g = idx / ipg_u32 as usize;
        let within = idx % ipg_u32 as usize;
        if g < bitmaps.len() {
            bitmaps[g][within / 8] |= 1u8 << (within % 8);
        }
    };
    for ino in 1..=10u32 {
        mark_inode(&mut inode_bitmaps, ino);
    }
    mark_inode(&mut inode_bitmaps, 11);
    for &ino in ino_of.values() {
        mark_inode(&mut inode_bitmaps, ino);
    }
    let inodes_used: u32 = inode_bitmaps
        .iter()
        .flat_map(|b| b.iter())
        .map(|byte| byte.count_ones())
        .sum::<u32>()
        .min(inodes_count_u)
        .max(11)
        // recount precisely below after padding handling; padding set later only in copies
        ;
    // precise used: count distinct ino numbers <= inodes_count that are marked (before padding)
    let inodes_used_precise: u32 = {
        let mut c = 0u32;
        let mut seen = std::collections::HashSet::new();
        for i in 1..=10u32 { seen.insert(i); }
        seen.insert(11);
        for &v in ino_of.values() { seen.insert(v); }
        for &v in &seen { if v >= 1 && v <= inodes_count_u { c += 1; } }
        c
    };
    let inodes_used = inodes_used_precise;
    let _ = inodes_used;

    // ---- EA block dedup state ----
    // key: canonical items encoded; value: (block, items, refcount index into ea_list)
    struct EaEntry { block: u64, items: Vec<XattrItem>, refcount: u32 }
    let mut ea_map: HashMap<Vec<u8>, usize> = HashMap::new();
    let mut ea_list: Vec<EaEntry> = Vec::new();
    let mut dedup_map: HashMap<[u8; 32], u64> = HashMap::new();

    // Prepare inodes in inode-number order.
    let mut inode_entries: Vec<(u32, Inode, Vec<u8>)> = Vec::new(); // ino, inode, in-inode xattr area bytes (may be empty)
    // helper to allocate data for a byte blob with holes/dedup; returns runs + referenced block count
    // dirs are handled separately (no holes/dedup)
    let mut unique_inos: Vec<u32> = ino_of.values().copied().collect();
    unique_inos.sort_unstable();
    unique_inos.dedup();

    // For nlink computation: count references per inode
    let mut refcount_of: HashMap<u32, u32> = HashMap::new();
    for &idx in &walk {
        let canon = resolve(tree, idx);
        if let Some(&ino) = ino_of.get(&canon) {
            *refcount_of.entry(ino).or_insert(0) += 1;
        }
    }

    for &ino in &unique_inos {
        // find canonical node index for this ino
        let node_idx = ino_of
            .iter()
            .find(|(&k, &v)| v == ino && resolve(tree, k) == k)
            .map(|(&k, _)| k)
            .unwrap_or(0);
        let is_lostfound = ino == 11;
        let is_root = ino == 2;
        let node = &tree.nodes[node_idx];
        let full_mode = if is_lostfound && lostfound_idx.is_none() {
            let m = if o_lost_found_mode(o) == 0 { 0o700 } else { o.lost_found_mode };
            0o040000 | m
        } else {
            tree.full_type_mode(node_idx)
        };
        let _ = is_root;
        let mut inode = Inode::default();
        inode.mode = full_mode as u16;
        inode.uid = if is_lostfound && lostfound_idx.is_none() { o.lost_found_uid } else { node.uid };
        inode.gid = if is_lostfound && lostfound_idx.is_none() { o.lost_found_gid } else { node.gid };
        let ts = o.timestamp as u32;
        inode.atime = ts;
        inode.ctime = ts;
        inode.mtime = ts;
        inode.extra_isize = if inode_size > 128 { 32 } else { 0 };
        inode.flags = 0;
        inode.generation = 0;

        let raw_xattrs: Vec<(String, Vec<u8>)> = if is_lostfound && lostfound_idx.is_none() {
            o.lost_found_xattrs.clone()
        } else {
            node.xattrs.clone()
        };
        let xitems = prepare_xattrs(&raw_xattrs);

        let mut iblocks_sectors: u64 = 0;

        match type_of(full_mode) {
            0o040000 => {
                // directory
                inode.flags = EXT4_EXTENTS_FL;
                // collect entries
                let mut entries: Vec<(u32, u8, Vec<u8>)> = Vec::new();
                let self_ino = ino;
                let parent_ino: u32 = if is_lostfound {
                    2
                } else if node.parent == node_idx {
                    ino
                } else {
                    ino_of.get(&resolve(tree, node.parent)).copied().unwrap_or(2)
                };
                entries.push((self_ino, crate::ext4::DT_DIR, b".".to_vec()));
                entries.push((parent_ino, crate::ext4::DT_DIR, b"..".to_vec()));
                if !is_lostfound {
                    if is_root && lostfound_idx.is_none() {
                        entries.push((11, crate::ext4::DT_DIR, b"lost+found".to_vec()));
                    }
                    let mut childs: Vec<usize> = node.children.clone();
                    childs.sort_by(|&a, &b| tree.nodes[a].name.cmp(&tree.nodes[b].name));
                    for c in childs {
                        let cino = ino_of.get(&resolve(tree, c)).copied().unwrap_or(2);
                        let cmode = tree.full_type_mode(resolve(tree, c));
                        entries.push((cino, file_type_of(cmode), tree.nodes[c].name.clone()));
                    }
                }
                // pack into blocks
                let mut blocks_data: Vec<Vec<u8>> = Vec::new();
                let mut cur: Vec<u8> = vec![0u8; bs as usize];
                let mut cur_used: usize = 0;
                let mut first_in_block = true;
                let mut flush = |cur: &mut Vec<u8>, blocks_data: &mut Vec<Vec<u8>>| {
                    blocks_data.push(std::mem::replace(cur, vec![0u8; bs as usize]));
                };
                for (cino, ftype, name) in &entries {
                    let need = align8(8 + name.len());
                    if cur_used + need > bs as usize && cur_used > 0 {
                        // pad previous entry to end of block: handled when writing entry?
                        // We rewrite rec_len of last entry in cur to fill.
                        // Find last entry offset by scanning.
                        let last_off = {
                            let mut off = 0usize;
                            let mut last = 0usize;
                            loop {
                                let rl = u16::from_le_bytes([cur[off + 4], cur[off + 5]]) as usize;
                                if rl == 0 { break; }
                                last = off;
                                if off + rl >= bs as usize { break; }
                                off += rl;
                                if off >= bs as usize { break; }
                            }
                            last
                        };
                        let rl = (bs as usize - last_off) as u16;
                        cur[last_off + 4..last_off + 6].copy_from_slice(&rl.to_le_bytes());
                        flush(&mut cur, &mut blocks_data);
                        cur_used = 0;
                        first_in_block = true;
                    }
                    let _ = first_in_block;
                    let e = OnDiskDirEntry {
                        inode: *cino,
                        rec_len: need as u16, // provisional; fixed at block end / next entry
                        name_len: name.len() as u16,
                        file_type: *ftype,
                        name: name.clone(),
                    };
                    let eb = e.to_bytes(true);
                    cur[cur_used..cur_used + eb.len()].copy_from_slice(&eb);
                    cur_used += need;
                    first_in_block = false;
                }
                // final block (always at least one)
                {
                    let last_off = {
                        let mut off = 0usize;
                        let mut last = 0usize;
                        if cur_used == 0 {
                            0
                        } else {
                            loop {
                                let rl = u16::from_le_bytes([cur[off + 4], cur[off + 5]]) as usize;
                                if rl == 0 { break; }
                                last = off;
                                if off + rl >= bs as usize { break; }
                                off += rl;
                                if off >= bs as usize { break; }
                            }
                            last
                        }
                    };
                    if cur_used == 0 {
                        // empty (should not happen due to . ..)
                        blocks_data.push(cur.clone());
                    } else {
                        let rl = (bs as usize - last_off) as u16;
                        cur[last_off + 4..last_off + 6].copy_from_slice(&rl.to_le_bytes());
                        blocks_data.push(cur.clone());
                    }
                }
                let min_blocks = if is_lostfound {
                    ceil_div(16384, bs as u64) as usize
                } else {
                    0
                };
                while blocks_data.len() < min_blocks {
                    let mut b = vec![0u8; bs as usize];
                    // empty dir block: single entry inode 0 rec_len=bs name_len=0
                    b[4..6].copy_from_slice(&(bs as u16).to_le_bytes());
                    blocks_data.push(b);
                }
                let mut logical_blocks: Vec<(u32, u64)> = Vec::new();
                for (li, bd) in blocks_data.iter().enumerate() {
                    let blk = {
                        let mut ctx = Ctx { bs, alloc: &mut alloc, writes: &mut writes, per_leaf };
                        let b = ctx.alloc.alloc()?;
                        b
                    };
                    writes.push(PendingWrite { block: blk, data: bd.clone() });
                    logical_blocks.push((li as u32, blk));
                    iblocks_sectors += (bs / 512) as u64;
                }
                inode.size = (blocks_data.len() as u64) * bs as u64;
                let runs = coalesce(logical_blocks);
                let (ib, idx_blocks) = {
                    let mut ctx = Ctx { bs, alloc: &mut alloc, writes: &mut writes, per_leaf };
                    ctx.build_root_extents(&runs)?
                };
                iblocks_sectors += idx_blocks * (bs / 512) as u64;
                inode.i_block = ib;
                // links
                let subdirs = node.children.iter().filter(|&&c| type_of(tree.full_type_mode(resolve(tree, c))) == 0o040000).count();
                let synthetic_lostfound = is_root && lostfound_idx.is_none();
                let links = if is_lostfound {
                    2
                } else {
                    2 + subdirs as u32 + u32::from(synthetic_lostfound)
                };
                inode.links_count = if links > 65000 { 1 } else { links as u16 };
            }
            0o100000 => {
                inode.flags = EXT4_EXTENTS_FL;
                let content = read_node_bytes(tree, node_idx);
                inode.size = content.len() as u64;
                let nblocks = ceil_div(content.len() as u64, bs as u64) as usize;
                let mut logical_blocks: Vec<(u32, u64)> = Vec::new();
                let mut referenced: u64 = 0;
                for li in 0..nblocks {
                    let start = li * bs as usize;
                    let end = ((li + 1) * bs as usize).min(content.len());
                    let mut chunk = vec![0u8; bs as usize];
                    chunk[..end - start].copy_from_slice(&content[start..end]);
                    if chunk.iter().all(|&b| b == 0) {
                        continue; // hole
                    }
                    if o.share_dup {
                        let h: [u8; 32] = Sha256::digest(&chunk).into();
                        if let Some(&existing) = dedup_map.get(&h) {
                            logical_blocks.push((li as u32, existing));
                            referenced += 1;
                            shared_any = true;
                            continue;
                        }
                        let blk = alloc.alloc()?;
                        dedup_map.insert(h, blk);
                        writes.push(PendingWrite { block: blk, data: chunk });
                        logical_blocks.push((li as u32, blk));
                        referenced += 1;
                    } else {
                        let blk = alloc.alloc()?;
                        writes.push(PendingWrite { block: blk, data: chunk });
                        logical_blocks.push((li as u32, blk));
                        referenced += 1;
                    }
                }
                iblocks_sectors += referenced * (bs / 512) as u64;
                let runs = coalesce(logical_blocks);
                let (ib, idx_blocks) = {
                    let mut ctx = Ctx { bs, alloc: &mut alloc, writes: &mut writes, per_leaf };
                    ctx.build_root_extents(&runs)?
                };
                iblocks_sectors += idx_blocks * (bs / 512) as u64;
                inode.i_block = ib;
                let links = if node.nlink > 0 && refcount_of.get(&ino).copied().unwrap_or(1) <= 1 {
                    node.nlink
                } else {
                    refcount_of.get(&ino).copied().unwrap_or(1).max(1)
                };
                inode.links_count = links.min(65000) as u16;
                if links > 65000 { inode.links_count = 1; }
            }
            0o120000 => {
                let target = symlink_target(tree, node_idx);
                inode.size = target.len() as u64;
                inode.links_count = 1;
                if target.len() < 60 {
                    inode.flags = 0;
                    inode.i_block[..target.len()].copy_from_slice(&target);
                } else {
                    inode.flags = EXT4_EXTENTS_FL;
                    let blk = alloc.alloc()?;
                    let mut chunk = vec![0u8; bs as usize];
                    chunk[..target.len().min(bs as usize)].copy_from_slice(&target[..target.len().min(bs as usize)]);
                    // (targets >= block size are not expected; truncate handling by first block only is avoided below)
                    if target.len() > bs as usize {
                        // write full target across blocks
                        writes.push(PendingWrite { block: blk, data: chunk });
                        let mut lbs = vec![(0u32, blk)];
                        let mut off = bs as usize;
                        let mut li = 1u32;
                        while off < target.len() {
                            let b2 = alloc.alloc()?;
                            let mut c2 = vec![0u8; bs as usize];
                            let e = (off + bs as usize).min(target.len());
                            c2[..e - off].copy_from_slice(&target[off..e]);
                            writes.push(PendingWrite { block: b2, data: c2 });
                            lbs.push((li, b2));
                            off = e;
                            li += 1;
                        }
                        iblocks_sectors += lbs.len() as u64 * (bs / 512) as u64;
                        let runs = coalesce(lbs);
                        let (ib, idxb) = {
                            let mut ctx = Ctx { bs, alloc: &mut alloc, writes: &mut writes, per_leaf };
                            ctx.build_root_extents(&runs)?
                        };
                        iblocks_sectors += idxb * (bs / 512) as u64;
                        inode.i_block = ib;
                    } else {
                        writes.push(PendingWrite { block: blk, data: chunk });
                        iblocks_sectors += (bs / 512) as u64;
                        let runs = vec![Run { logical: 0, phys: blk, len: 1 }];
                        let (ib, idxb) = {
                            let mut ctx = Ctx { bs, alloc: &mut alloc, writes: &mut writes, per_leaf };
                            ctx.build_root_extents(&runs)?
                        };
                        iblocks_sectors += idxb * (bs / 512) as u64;
                        inode.i_block = ib;
                    }
                }
            }
            _ => {
                // char/block/fifo/socket/unknown
                inode.flags = 0;
                inode.links_count = if node.nlink > 0 { node.nlink.min(65000) as u16 } else { 1 };
                inode.size = 0;
                if type_of(full_mode) == 0o020000 || type_of(full_mode) == 0o060000 {
                    let rdev = rdev_of(tree, node_idx);
                    let (maj, min) = decode_major_minor(rdev);
                    encode_rdev(maj, min, &mut inode.i_block);
                }
            }
        }

        inode.blocks = iblocks_sectors;

        // xattrs
        let mut in_inode_area: Vec<u8> = Vec::new();
        if !xitems.is_empty() {
            let base = 128 + inode.extra_isize as usize;
            let total = inode_size as usize;
            if inode_size > 128 {
                if let Some(area) = build_xattr_area(&xitems, base, total, false) {
                    in_inode_area = area;
                }
            }
            if in_inode_area.is_empty() {
                // EA block (dedup by canonical encoding)
                let mut key: Vec<u8> = Vec::new();
                for it in &xitems {
                    key.push(it.index);
                    key.extend_from_slice(&(it.name.len() as u32).to_le_bytes());
                    key.extend_from_slice(&it.name);
                    key.extend_from_slice(&(it.value.len() as u64).to_le_bytes());
                    key.extend_from_slice(&it.value);
                }
                let ea_idx = if let Some(&i) = ea_map.get(&key) {
                    i
                } else {
                    let blk = alloc.alloc()?;
                    let area = build_xattr_area(&xitems, 0, bs as usize, true).ok_or_else(|| DnaError::other(ERR_ALLOC))?;
                    writes.push(PendingWrite { block: blk, data: area });
                    let i = ea_list.len();
                    ea_list.push(EaEntry { block: blk, items: xitems.clone(), refcount: 0 });
                    ea_map.insert(key, i);
                    i
                };
                ea_list[ea_idx].refcount += 1;
                inode.file_acl = ea_list[ea_idx].block;
                inode.blocks += (bs / 512) as u64;
            }
        }
        inode_entries.push((ino, inode, in_inode_area));
    }

    // If tree had no lost+found, inode 11 was not in unique_inos. Create it now
    // by processing a synthetic entry: easier — check and append.
    if lostfound_idx.is_none() && !unique_inos.contains(&11) {
        // Build a synthetic lost+found dir inode.
        let mut inode = Inode::default();
        let m = if o.lost_found_mode == 0 { 0o700 } else { o.lost_found_mode };
        inode.mode = (0o040000 | m) as u16;
        inode.uid = o.lost_found_uid;
        inode.gid = o.lost_found_gid;
        let ts = o.timestamp as u32;
        inode.atime = ts; inode.ctime = ts; inode.mtime = ts;
        inode.extra_isize = if inode_size > 128 { 32 } else { 0 };
        inode.flags = EXT4_EXTENTS_FL;
        inode.links_count = 2;
        // dir blocks: first with . .., rest empty
        let nmin = ceil_div(16384, bs as u64) as usize;
        let mut lbs: Vec<(u32, u64)> = Vec::new();
        let mut sectors: u64 = 0;
        for li in 0..nmin {
            let mut bd = vec![0u8; bs as usize];
            if li == 0 {
                let e1 = OnDiskDirEntry { inode: 11, rec_len: 12, name_len: 1, file_type: crate::ext4::DT_DIR, name: b".".to_vec() };
                let b1 = e1.to_bytes(true);
                bd[..b1.len()].copy_from_slice(&b1);
                let e2 = OnDiskDirEntry { inode: 2, rec_len: (bs as usize - 12) as u16, name_len: 2, file_type: crate::ext4::DT_DIR, name: b"..".to_vec() };
                let b2 = e2.to_bytes(true);
                bd[12..12 + b2.len()].copy_from_slice(&b2);
            } else {
                bd[4..6].copy_from_slice(&(bs as u16).to_le_bytes());
            }
            let blk = alloc.alloc()?;
            writes.push(PendingWrite { block: blk, data: bd });
            lbs.push((li as u32, blk));
            sectors += (bs / 512) as u64;
        }
        inode.size = (nmin as u64) * bs as u64;
        let runs = coalesce(lbs);
        let (ib, idxb) = {
            let mut ctx = Ctx { bs, alloc: &mut alloc, writes: &mut writes, per_leaf };
            ctx.build_root_extents(&runs)?
        };
        sectors += idxb * (bs / 512) as u64;
        inode.blocks = sectors;
        inode.i_block = ib;
        // xattrs
        let mut area: Vec<u8> = Vec::new();
        let xitems = prepare_xattrs(&o.lost_found_xattrs);
        if !xitems.is_empty() && inode_size > 128 {
            let base = 128 + inode.extra_isize as usize;
            if let Some(a) = build_xattr_area(&xitems, base, inode_size as usize, false) {
                area = a;
            } else {
                let blk = alloc.alloc()?;
                let ad = build_xattr_area(&xitems, 0, bs as usize, true).ok_or_else(|| DnaError::other(ERR_ALLOC))?;
                writes.push(PendingWrite { block: blk, data: ad });
                ea_list.push(EaEntry { block: blk, items: xitems, refcount: 1 });
                inode.file_acl = blk;
                inode.blocks += (bs / 512) as u64;
            }
        }
        inode_entries.push((11, inode, area));
        inode_entries.sort_by_key(|e| e.0);
    }

    // patch EA block headers with refcount/hash
    for ea in ea_list.iter() {
        if let Some(w) = writes.iter_mut().find(|w| w.block == ea.block) {
            let hdr = XattrHeader {
                magic: XATTR_MAGIC,
                refcount: ea.refcount.max(1),
                blocks: 1,
                hash: ea_block_hash(&ea.items),
                checksum: 0,
                reserved: [0; 3],
            };
            w.data[0..32].copy_from_slice(&hdr.to_bytes());
        }
    }

    // ---- counts ----
    // padding bits in copies of bitmaps
    let mut block_bitmaps = alloc.block_bitmaps.clone();
    for g in 0..groups as usize {
        let gb = group_blocks(g as u64);
        for bit in gb..(bs as u64 * 8) {
            block_bitmaps[g][(bit / 8) as usize] |= 1u8 << (bit % 8);
        }
    }
    let mut inode_bitmaps_pad = inode_bitmaps.clone();
    for g in 0..groups as usize {
        for bit in ipg..(bs as u64 * 8) {
            inode_bitmaps_pad[g][(bit / 8) as usize] |= 1u8 << (bit % 8);
        }
    }
    let count_free_bits = |bm: &[Vec<u8>], valid_per_group: &[u64]| -> u64 {
        let mut free = 0u64;
        for (g, b) in bm.iter().enumerate() {
            let valid = valid_per_group[g];
            for bit in 0..valid {
                if b[(bit / 8) as usize] >> (bit % 8) & 1 == 0 {
                    free += 1;
                }
            }
        }
        free
    };
    let group_blocks_vec: Vec<u64> = (0..groups).map(|g| group_blocks(g)).collect();
    let free_blocks = count_free_bits(&block_bitmaps, &group_blocks_vec);
    let ipg_vec: Vec<u64> = vec![ipg; groups as usize];
    let free_inodes = count_free_bits(&inode_bitmaps, &ipg_vec);

    let r_blocks = ((blocks_count as f64) * o.geometry.reserved_percent / 100.0) as u64;

    // used dirs per group
    let mut used_dirs: Vec<u64> = vec![0; groups as usize];
    for (_, ino_ref, _) in &inode_entries {
        if ino_ref.is_dir() {
            // find ino number via entries order: we stored ino as first elem; loop properly below
        }
    }
    for (ino, inode_ref, _) in &inode_entries {
        if inode_ref.is_dir() {
            let g = ((*ino - 1) as u64 / ipg) as usize;
            if g < used_dirs.len() {
                used_dirs[g] += 1;
            }
        }
    }

    // ---- superblock ----
    let hash_seed_u32: [u32; 4] = [
        u32::from_le_bytes(o.hash_seed[0..4].try_into().unwrap()),
        u32::from_le_bytes(o.hash_seed[4..8].try_into().unwrap()),
        u32::from_le_bytes(o.hash_seed[8..12].try_into().unwrap()),
        u32::from_le_bytes(o.hash_seed[12..16].try_into().unwrap()),
    ];
    let mut sb = Superblock::default();
    sb.inodes_count = inodes_count_u;
    sb.blocks_count_lo = blocks_count as u32;
    sb.blocks_count_hi = (blocks_count >> 32) as u32;
    sb.r_blocks_count_lo = r_blocks as u32;
    sb.r_blocks_count_hi = (r_blocks >> 32) as u32;
    sb.free_blocks_count_lo = free_blocks as u32;
    sb.free_blocks_count_hi = (free_blocks >> 32) as u32;
    sb.free_inodes_count = free_inodes as u32;
    sb.first_data_block = first_data_block as u32;
    sb.log_block_size = log_bs;
    sb.log_cluster_size = log_bs;
    sb.blocks_per_group = blocks_per_group as u32;
    sb.clusters_per_group = blocks_per_group as u32;
    sb.inodes_per_group = ipg_u32;
    sb.mnt_count = 0;
    sb.max_mnt_count = -1;
    sb.magic = EXT4_SUPER_MAGIC;
    sb.state = 1;
    sb.errors = 1;
    sb.minor_rev_level = 0;
    sb.lastcheck = o.timestamp as u32;
    sb.checkinterval = 0;
    sb.creator_os = 0;
    sb.rev_level = 1;
    sb.def_resuid = 0;
    sb.def_resgid = 0;
    sb.first_ino = 11;
    sb.inode_size = inode_size;
    sb.block_group_nr = 0;
    sb.feature_compat = compat::EXT_ATTR;
    sb.feature_incompat = incompat::FILETYPE | incompat::EXTENTS;
    sb.feature_ro_compat = ro_compat::SPARSE_SUPER
        | ro_compat::LARGE_FILE
        | ro_compat::HUGE_FILE
        | ro_compat::DIR_NLINK
        | ro_compat::EXTRA_ISIZE
        | if shared_any { 0x4000 } else { 0 };
    sb.uuid = o.uuid;
    let label_bytes = o.label.as_bytes();
    sb.volume_name[..label_bytes.len().min(16)].copy_from_slice(&label_bytes[..label_bytes.len().min(16)]);
    let lm = o.last_mounted.as_bytes();
    sb.last_mounted[..lm.len().min(64)].copy_from_slice(&lm[..lm.len().min(64)]);
    sb.hash_seed = hash_seed_u32;
    sb.def_hash_version = 1; // half_md4
    sb.jnl_backup_type = 0;
    sb.desc_size = 32;
    sb.default_mount_opts = 0;
    sb.first_meta_bg = 0;
    sb.mkfs_time = o.timestamp as u32;
    sb.min_extra_isize = 32;
    sb.want_extra_isize = 32;
    sb.flags = 0;
    sb.journal_inum = 0;

    let make_sb_bytes = |sb_ref: &Superblock| -> Vec<u8> {
        let mut b = sb_ref.to_bytes();
        // s_wtime at 0x30 (struct has no field)
        b[0x30..0x34].copy_from_slice(&(o.timestamp as u32).to_le_bytes());
        b
    };

    // group descriptors
    let mut descs: Vec<GroupDesc> = Vec::new();
    for g in 0..groups {
        let l = &layouts[g as usize];
        let gb = group_blocks(g);
        let fb = (0..gb).filter(|&bit| alloc.block_bitmaps[g as usize][(bit / 8) as usize] >> (bit % 8) & 1 == 0).count() as u64;
        let fi = (0..ipg).filter(|&bit| inode_bitmaps[g as usize][(bit / 8) as usize] >> (bit % 8) & 1 == 0).count() as u64;
        descs.push(GroupDesc {
            block_bitmap: l.block_bitmap,
            inode_bitmap: l.inode_bitmap,
            inode_table: l.inode_table,
            free_blocks_count: fb,
            free_inodes_count: fi,
            used_dirs_count: used_dirs[g as usize],
            flags: 0, // INODE_UNINIT/BLOCK_UNINIT require uninit_bg or metadata_csum
            exclude_bitmap: 0,
            block_bitmap_csum: 0,
            inode_bitmap_csum: 0,
            // Without uninit_bg/metadata_csum, e2fsck requires
            // bg_itable_unused == 0 (PR_0_GDT_UNINIT otherwise).
            itable_unused: 0,
            checksum: 0,
        });
    }
    let mut gdt_data = vec![0u8; (gdt_blocks * bs as u64) as usize];
    for (i, d) in descs.iter().enumerate() {
        let b = d.to_bytes(32);
        gdt_data[i * 32..i * 32 + 32].copy_from_slice(&b);
    }

    // ---- write file ----
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(out)?;
    file.set_len(blocks_count * bs as u64)?;

    let write_at = |file: &mut std::fs::File, offset: u64, data: &[u8]| -> Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileExt;
            file.write_all_at(data, offset)?;
        }
        #[cfg(not(unix))]
        {
            file.seek(SeekFrom::Start(offset))?;
            file.write_all(data)?;
        }
        Ok(())
    };

    // data / dir / index / EA writes (skip all-zero blocks to leave holes)
    for w in &writes {
        if w.data.iter().all(|&b| b == 0) {
            continue;
        }
        write_at(&mut file, w.block * bs as u64, &w.data)?;
    }
    // bitmaps
    for g in 0..groups as usize {
        let l = &layouts[g];
        write_at(&mut file, l.block_bitmap * bs as u64, &block_bitmaps[g])?;
        write_at(&mut file, l.inode_bitmap * bs as u64, &inode_bitmaps_pad[g])?;
    }
    // inode tables
    for g in 0..groups as usize {
        let itable_start = layouts[g].inode_table;
        let mut table = vec![0u8; (itable_blocks * bs as u64) as usize];
        for (ino, inode_ref, area) in &inode_entries {
            let idx = (*ino - 1) as u64;
            if idx / ipg != g as u64 {
                continue;
            }
            let within = (idx % ipg) as usize;
            let off = within * inode_size as usize;
            let bytes = inode_ref.to_bytes(inode_size as usize);
            table[off..off + bytes.len()].copy_from_slice(&bytes);
            if !area.is_empty() {
                let base = 128 + inode_ref.extra_isize as usize;
                table[off + base..off + base + area.len()].copy_from_slice(area);
            }
        }
        // write non-zero chunks (whole table write is fine; holes lost but correct)
        write_at(&mut file, itable_start * bs as u64, &table)?;
    }
    // superblocks + GDTs
    for g in 0..groups {
        if let Some(sb_blk) = layouts[g as usize].sb_block {
            let mut this_sb = sb.clone();
            this_sb.block_group_nr = g as u16;
            let bytes = make_sb_bytes(&this_sb);
            let sb_off = if bs == 1024 {
                if g == 0 { 1024 } else { sb_blk * bs as u64 }
            } else {
                sb_blk * bs as u64 + 1024
            };
            write_at(&mut file, sb_off, &bytes[..1024])?;
            if let Some(gdt_blk) = layouts[g as usize].gdt_start {
                write_at(&mut file, gdt_blk * bs as u64, &gdt_data)?;
            }
        }
    }
    file.flush()?;

    let blocks_used = blocks_count - free_blocks;
    Ok(WriteStats {
        inodes_used,
        inodes_count: inodes_count_u,
        blocks_used,
        blocks_count,
        groups: groups as u32,
        backup_superblocks,
    })
}

// helper used above (lost_found_mode selection in one spot)
fn o_lost_found_mode(o: &WriteOptions) -> u32 {
    o.lost_found_mode
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn scan_opts() -> crate::fstree::ScanOptions {
        crate::fstree::ScanOptions {
            mount_point: "/".to_string(),
            fs_config: None,
            file_contexts: None,
            timestamp: Some(1700000000),
            preserve_mtime: false,
            all_root: true,
            force_uid: None,
            force_gid: None,
            uid_offset: 0,
            gid_offset: 0,
            exclude_paths: Vec::new(),
            exclude_regex: Vec::new(),
        }
    }

    fn options(blocks: u64, bs: u32) -> WriteOptions {
        WriteOptions {
            geometry: Geometry {
                block_size: bs,
                blocks_count: blocks,
                inode_size: 256,
                inodes_count: None,
                inode_ratio: 16384,
                reserved_percent: 0.0,
            },
            label: "test".to_string(),
            last_mounted: "/".to_string(),
            uuid: [7u8; 16],
            hash_seed: [3u8; 16],
            timestamp: 1700000000,
            share_dup: false,
            lost_found_mode: 0o700,
            lost_found_uid: 0,
            lost_found_gid: 0,
            lost_found_xattrs: Vec::new(),
        }
    }

    fn build_src() -> (tempfile::TempDir, crate::fstree::Tree) {
        let td = tempfile::tempdir().unwrap();
        let root = td.path();
        std::fs::create_dir(root.join("dir")).unwrap();
        std::fs::create_dir(root.join("many")).unwrap();
        for i in 0..300 {
            std::fs::write(root.join("many").join(format!("f{:03}", i)), format!("content {}", i)).unwrap();
        }
        let mut big = vec![0u8; 1024 * 1024];
        for i in 0..big.len() { big[i] = (i % 251) as u8; }
        std::fs::write(root.join("big.bin"), &big).unwrap();
        std::fs::write(root.join("empty"), b"").unwrap();
        let mut holey = vec![0u8; 8192];
        holey[4096..4100].copy_from_slice(b"HOLE");
        std::fs::write(root.join("holey"), &holey).unwrap();
        std::fs::write(root.join("orig"), b"hardlink-data").unwrap();
        std::fs::hard_link(root.join("orig"), root.join("linkcopy")).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("big.bin", root.join("shortlink")).unwrap();
            std::os::unix::fs::symlink("some/really/long/target/path/that/exceeds/sixty/bytes/for/sure/yes/long", root.join("longlink")).unwrap();
        }
        std::fs::write(root.join("dir").join("inner.txt"), b"inner").unwrap();
        let (mut tree, _rep) = crate::fstree::scan(root, &scan_opts()).unwrap();
        // xattrs on some nodes
        for n in tree.nodes.iter_mut() {
            let p = n.path.clone();
            if p.ends_with("inner.txt") {
                n.xattrs.push(("security.selinux".to_string(), b"u:object_r:system_file:s0\0".to_vec()));
            }
            if p.ends_with("big.bin") {
                n.xattrs.push(("security.capability".to_string(), vec![0u8; 20]));
                n.xattrs.push(("security.selinux".to_string(), b"u:object_r:system_file:s0\0".to_vec()));
            }
            if p.ends_with("orig") {
                // too big for in-inode (256-byte inode)
                n.xattrs.push(("user.big".to_string(), vec![b'x'; 300]));
            }
        }
        (td, tree)
    }

    fn recount(image: &Path, reader: &crate::ext4::reader::Ext4Reader) -> (u64, u64) {
        let sb = reader.superblock();
        let bs = reader.block_size() as u64;
        let data = std::fs::read(image).unwrap();
        let gdt_off = if bs == 1024 { 2 * bs } else { bs };
        let groups = ((sb.blocks_count() - sb.first_data_block as u64) + sb.blocks_per_group as u64 - 1) / sb.blocks_per_group as u64;
        let mut free_blocks = 0u64;
        let mut free_inodes = 0u64;
        for g in 0..groups {
            let gd = GroupDesc::parse(&data[(gdt_off as usize + g as usize * 32)..], 32).unwrap();
            let bb = &data[(gd.block_bitmap * bs) as usize..((gd.block_bitmap + 1) * bs) as usize];
            let ib = &data[(gd.inode_bitmap * bs) as usize..((gd.inode_bitmap + 1) * bs) as usize];
            let gstart = sb.first_data_block as u64 + g * sb.blocks_per_group as u64;
            let gblocks = (sb.blocks_count() - gstart).min(sb.blocks_per_group as u64);
            for bit in 0..gblocks {
                if bb[(bit / 8) as usize] >> (bit % 8) & 1 == 0 { free_blocks += 1; }
            }
            for bit in 0..sb.inodes_per_group as u64 {
                if ib[(bit / 8) as usize] >> (bit % 8) & 1 == 0 { free_inodes += 1; }
            }
            // GDT counts must match bitmap recount for this group
            let gfb = (0..gblocks).filter(|&bit| bb[(bit / 8) as usize] >> (bit % 8) & 1 == 0).count() as u64;
            let gfi = (0..sb.inodes_per_group as u64).filter(|&bit| ib[(bit / 8) as usize] >> (bit % 8) & 1 == 0).count() as u64;
            assert_eq!(gd.free_blocks_count, gfb, "group {} free blocks", g);
            assert_eq!(gd.free_inodes_count, gfi, "group {} free inodes", g);
        }
        (free_blocks, free_inodes)
    }

    fn find_in_dir(reader: &crate::ext4::reader::Ext4Reader, dir_ino: u32, name: &str) -> u32 {
        let inode = reader.read_inode(dir_ino).unwrap();
        let entries = reader.read_dir_ino(dir_ino, &inode).unwrap();
        for e in &entries {
            if e.name == name {
                return e.inode;
            }
        }
        panic!("not found {} in dir {}", name, dir_ino);
    }

    #[test]
    fn roundtrip() {
        let (_td, tree) = build_src();
        let img_dir = tempfile::tempdir().unwrap();
        let img = img_dir.path().join("out.img");
        let blocks = plan_blocks_needed(&tree, 4096, 256);
        let stats = write_image(&tree, &img, &options(blocks, 4096)).unwrap();
        assert!(stats.inodes_used >= 11);
        assert_eq!(std::fs::metadata(&img).unwrap().len(), blocks * 4096);

        let reader = crate::ext4::reader::Ext4Reader::open(&img).unwrap();
        let sb = reader.superblock();
        assert_eq!(sb.magic, crate::ext4::EXT4_SUPER_MAGIC);
        assert_eq!(sb.inodes_count, stats.inodes_count);

        // big file contents
        let big_ino = find_in_dir(&reader, 2, "big.bin");
        let big_inode = reader.read_inode(big_ino).unwrap();
        let big = reader.read_all_ino(big_ino, &big_inode).unwrap();
        assert_eq!(big.len(), 1024 * 1024);
        // big.bin is filled with (i % 251); 4096 % 251 == 80
        assert_eq!(&big[4096..4100], &[80, 81, 82, 83]);

        // empty + holey
        let empty_ino = find_in_dir(&reader, 2, "empty");
        let ei = reader.read_inode(empty_ino).unwrap();
        assert_eq!(reader.read_all_ino(empty_ino, &ei).unwrap().len(), 0);
        let holey_ino = find_in_dir(&reader, 2, "holey");
        let hi = reader.read_inode(holey_ino).unwrap();
        let holey = reader.read_all_ino(holey_ino, &hi).unwrap();
        assert_eq!(holey.len(), 8192);
        assert_eq!(&holey[4096..4100], b"HOLE");

        // many files
        let many_ino = find_in_dir(&reader, 2, "many");
        let mi = reader.read_inode(many_ino).unwrap();
        let entries = reader.read_dir_ino(many_ino, &mi).unwrap();
        assert_eq!(entries.iter().filter(|e| e.name.starts_with('f')).count(), 300);

        // hard links share inode
        let o1 = find_in_dir(&reader, 2, "orig");
        let o2 = find_in_dir(&reader, 2, "linkcopy");
        assert_eq!(o1, o2);

        // symlinks
        let s_ino = find_in_dir(&reader, 2, "shortlink");
        let si = reader.read_inode(s_ino).unwrap();
        assert_eq!(reader.read_symlink(s_ino, &si).unwrap(), "big.bin");
        let l_ino = find_in_dir(&reader, 2, "longlink");
        let li = reader.read_inode(l_ino).unwrap();
        assert!(reader.read_symlink(l_ino, &li).unwrap().len() > 60);

        // xattrs: selinux on inner.txt, big user.big on orig (EA block)
        let dir_ino = find_in_dir(&reader, 2, "dir");
        let inner_ino = find_in_dir(&reader, dir_ino, "inner.txt");
        let ii = reader.read_inode(inner_ino).unwrap();
        let xs = reader.xattrs(inner_ino, &ii).unwrap();
        assert!(xs.iter().any(|(k, v)| k.contains("selinux") && v.starts_with(b"u:object_r")), "selinux xattr {:?}", xs.iter().map(|x| x.0.clone()).collect::<Vec<_>>());

        let oi = reader.read_inode(o1).unwrap();
        let xs2 = reader.xattrs(o1, &oi).unwrap();
        assert!(xs2.iter().any(|(k, v)| k.contains("big") && v.len() == 300), "EA xattr {:?}", xs2.iter().map(|x| (x.0.clone(), x.1.len())).collect::<Vec<_>>());

        // bitmap recount vs superblock
        let (fb, fi) = recount(&img, &reader);
        let sb_free_blocks = sb.free_blocks_count_lo as u64 | ((sb.free_blocks_count_hi as u64) << 32);
        assert_eq!(fb, sb_free_blocks);
        assert_eq!(fi, sb.free_inodes_count as u64);

        // extract round-trip
        let outd = tempfile::tempdir().unwrap();
        crate::ext4::extract::extract(&img, outd.path()).unwrap();
        assert_eq!(std::fs::read(outd.path().join("big.bin")).unwrap().len(), 1024 * 1024);
        assert_eq!(std::fs::read(outd.path().join("dir/inner.txt")).unwrap(), b"inner");
    }

    #[test]
    fn does_not_fit() {
        let (_td, tree) = build_src();
        let img_dir = tempfile::tempdir().unwrap();
        let img = img_dir.path().join("small.img");
        let err = write_image(&tree, &img, &options(64, 4096)).unwrap_err();
        assert!(err.to_string().contains("Could not allocate block"), "{}", err);
    }
}
