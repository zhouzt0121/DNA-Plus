//! EROFS image writer used by `dna mkerofs`.
//!
//! Layout: block 0 holds the superblock (with optional compression
//! config records right after it), metadata (inodes, inline xattrs,
//! inline tails and compressed-file zmap headers) starts at block 1,
//! followed by plain / compressed file data blocks in tree order.

use crate::erofs::{
    crc32c, Dirent, InodeCompact, InodeExtended, SuperBlock, XattrIbodyHeader,
    EROFS_DIRENT_SIZE, EROFS_FT_BLKDEV, EROFS_FT_CHRDEV, EROFS_FT_DIR, EROFS_FT_FIFO,
    EROFS_FT_REG_FILE, EROFS_FT_SOCK, EROFS_FT_SYMLINK, EROFS_INODE_COMPACT_SIZE,
    EROFS_INODE_EXTENDED_SIZE, EROFS_SUPER_BLOCK_SIZE, EROFS_SUPER_OFFSET, INCOMPAT_BIG_PCLUSTER,
    INCOMPAT_COMPR_CFGS, INCOMPAT_ZERO_PADDING, SB_CHKSUM, XATTR_NAME_INDEX_SECURITY,
    XATTR_NAME_INDEX_USER, XATTR_NAME_INDEX_LUSTRE,
    XATTR_NAME_INDEX_POSIX_ACL_ACCESS, XATTR_NAME_INDEX_POSIX_ACL_DEFAULT,
    COMPRESSED_FULL, FLAT_INLINE, FLAT_PLAIN,
};
use crate::fstree::Tree;
use crate::{DnaError, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

// Root-inode ownership fix-ups (`fs_config` entry for "/", "" or
// "<mount>/"), see the module docs in `tree.rs`.
#[path = "tree.rs"]
pub mod tree;

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Compression {
    pub alg: u8,
    pub level: Option<i32>,
    pub max_pcluster_blocks: u32,
}

#[derive(Debug, Clone)]
pub struct WriterOptions {
    pub block_size: u32,
    pub build_time: u64,
    pub build_time_nsec: u32,
    pub uuid: [u8; 16],
    pub volume_name: String,
    pub inline_data: bool,
    pub force_extended: bool,
    pub force_compact: bool,
    pub compression: Option<Compression>,
    pub use_source_mtime: bool,
}

impl Default for WriterOptions {
    fn default() -> Self {
        WriterOptions {
            block_size: 4096,
            build_time: 0,
            build_time_nsec: 0,
            uuid: [0; 16],
            volume_name: String::new(),
            inline_data: true,
            force_extended: false,
            force_compact: false,
            compression: None,
            use_source_mtime: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WriteStats {
    pub inodes: u64,
    pub blocks: u64,
    pub compressed_files: u64,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn align_up(v: u64, a: u64) -> u64 {
    if a == 0 {
        return v;
    }
    (v + a - 1) / a * a
}

fn file_type_of(mode: u32) -> u8 {
    match mode & 0o170000 {
        0o100000 => EROFS_FT_REG_FILE,
        0o040000 => EROFS_FT_DIR,
        0o120000 => EROFS_FT_SYMLINK,
        0o020000 => EROFS_FT_CHRDEV,
        0o060000 => EROFS_FT_BLKDEV,
        0o010000 => EROFS_FT_FIFO,
        0o140000 => EROFS_FT_SOCK,
        _ => EROFS_FT_REG_FILE,
    }
}

fn is_dir(mode: u32) -> bool {
    mode & 0o170000 == 0o040000
}
fn is_reg(mode: u32) -> bool {
    mode & 0o170000 == 0o100000
}
fn is_symlink(mode: u32) -> bool {
    mode & 0o170000 == 0o120000
}
fn is_special(mode: u32) -> bool {
    matches!(mode & 0o170000, 0o020000 | 0o060000)
}

fn read_node_data(tree: &Tree, idx: usize) -> Result<Vec<u8>> {
    let node = &tree.nodes[idx];
    if is_symlink(tree.full_type_mode(idx)) {
        if let crate::fstree::Kind::Symlink(target) = &node.kind {
            return Ok(target.clone());
        }
        if let Some(d) = &node.data {
            return Ok(d.clone());
        }
        if let Some(src) = &node.src {
            let target = std::fs::read_link(src)?;
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                return Ok(target.as_os_str().as_bytes().to_vec());
            }
            #[allow(unreachable_code)]
            return Ok(target.to_string_lossy().replace('\\', "/").into_bytes());
        }
        return Ok(Vec::new());
    }
    if let Some(d) = &node.data {
        return Ok(d.clone());
    }
    if let Some(src) = &node.src {
        if src.is_file() {
            return std::fs::read(src).map_err(DnaError::from);
        }
    }
    Ok(Vec::new())
}

/// Size hint (no read) used to pick the compression strategy: big files
/// are compressed as one segment-parallel unit, small files go through
/// the per-file thread pool.
fn node_size_hint(tree: &Tree, idx: usize) -> u64 {
    let node = &tree.nodes[idx];
    if let Some(d) = &node.data {
        return d.len() as u64;
    }
    if node.size > 0 {
        return node.size;
    }
    if let Some(src) = &node.src {
        if let Ok(md) = std::fs::metadata(src) {
            return md.len();
        }
    }
    0
}

fn node_rdev(tree: &Tree, idx: usize) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Some(src) = &tree.nodes[idx].src {
            if let Ok(md) = std::fs::symlink_metadata(src) {
                return md.rdev() as u32;
            }
        }
    }
    let _ = (tree, idx);
    0
}

/// Build the inline xattr ibody blob (header + entries), or empty.
fn build_xattr_blob(xattrs: &[(String, Vec<u8>)]) -> Vec<u8> {
    #[derive(Clone)]
    struct Ent {
        index: u8,
        name: Vec<u8>,
        value: Vec<u8>,
    }
    let mut ents: Vec<Ent> = Vec::new();
    for (k, v) in xattrs {
        let (index, name): (u8, Vec<u8>) = if let Some(rest) = k.strip_prefix("security.") {
            (XATTR_NAME_INDEX_SECURITY, rest.as_bytes().to_vec())
        } else if let Some(rest) = k.strip_prefix("trusted.") {
            (XATTR_NAME_INDEX_USER, rest.as_bytes().to_vec())
        } else if let Some(rest) = k.strip_prefix("lustre.") {
            (XATTR_NAME_INDEX_LUSTRE, rest.as_bytes().to_vec())
        } else if k == "system.posix_acl_access" {
            (XATTR_NAME_INDEX_POSIX_ACL_ACCESS, Vec::new())
        } else if k == "system.posix_acl_default" {
            (XATTR_NAME_INDEX_POSIX_ACL_DEFAULT, Vec::new())
        } else {
            continue;
        };
        if name.len() > 255 {
            continue;
        }
        ents.push(Ent {
            index,
            name,
            value: v.clone(),
        });
    }
    if ents.is_empty() {
        return Vec::new();
    }
    ents.sort_by(|a, b| a.index.cmp(&b.index).then(a.name.cmp(&b.name)));
    let mut blob = vec![0u8; 12];
    let hdr = XattrIbodyHeader {
        name_filter: 0,
        shared_count: 0,
        reserved: [0; 7],
    };
    blob[0..4].copy_from_slice(&hdr.name_filter.to_le_bytes());
    blob[4] = hdr.shared_count;
    for e in &ents {
        let start = blob.len();
        blob.push(e.name.len() as u8);
        blob.push(e.index);
        blob.extend_from_slice(&(e.value.len() as u16).to_le_bytes());
        blob.extend_from_slice(&e.name);
        blob.extend_from_slice(&e.value);
        while (blob.len() - start) % 4 != 0 {
            blob.push(0);
        }
    }
    blob
}

fn xattr_icount(blob_len: usize) -> u16 {
    if blob_len == 0 {
        0
    } else {
        ((blob_len - 12) / 4 + 1) as u16
    }
}

// ---------------------------------------------------------------------------
// Directory packing
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct DirEnt {
    name: Vec<u8>,
    child: usize,
    file_type: u8,
}

/// Pack dirents into blocks. Returns (blocks, total_size) where each
/// block is a Vec of entries and total_size counts full blocks at
/// block_size plus the actually used bytes of the last block.
fn pack_dir(
    mut entries: Vec<DirEnt>,
    blksz: usize,
) -> (Vec<Vec<DirEnt>>, u64) {
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let mut blocks: Vec<Vec<DirEnt>> = Vec::new();
    let mut cur: Vec<DirEnt> = Vec::new();
    let mut cur_used: usize = 0;
    for e in entries {
        let need = EROFS_DIRENT_SIZE + e.name.len();
        if !cur.is_empty() && cur_used + need > blksz {
            blocks.push(std::mem::take(&mut cur));
            cur_used = 0;
        }
        cur_used += need;
        cur.push(e);
    }
    if !cur.is_empty() || blocks.is_empty() {
        blocks.push(cur);
    }
    let n = blocks.len();
    let mut total: u64 = 0;
    for (i, b) in blocks.iter().enumerate() {
        if i + 1 == n {
            let used: usize =
                b.iter().map(|e| EROFS_DIRENT_SIZE + e.name.len()).sum();
            total += used as u64;
        } else {
            total += blksz as u64;
        }
    }
    (blocks, total)
}

fn dir_block_bytes(block: &[DirEnt], nids: &HashMap<usize, u64>) -> Vec<u8> {
    let count = block.len();
    let mut used = EROFS_DIRENT_SIZE * count;
    for e in block {
        used += e.name.len();
    }
    let mut out = vec![0u8; used];
    let mut nameoff = (EROFS_DIRENT_SIZE * count) as u16;
    let mut no = (EROFS_DIRENT_SIZE * count) as u16;
    for e in block {
        let start = no as usize;
        out[start..start + e.name.len()].copy_from_slice(&e.name);
        no += e.name.len() as u16;
    }
    let _ = used;
    for (i, e) in block.iter().enumerate() {
        let d = Dirent {
            nid: nids.get(&e.child).copied().unwrap_or(0),
            nameoff,
            file_type: e.file_type,
            reserved: 0,
        };
        let b = d.to_bytes();
        out[i * EROFS_DIRENT_SIZE..(i + 1) * EROFS_DIRENT_SIZE].copy_from_slice(&b);
        nameoff += e.name.len() as u16;
    }
    out
}

// ---------------------------------------------------------------------------
// Layout records
// ---------------------------------------------------------------------------

#[allow(dead_code)]
struct Layout {
    canon: usize,
    nid: u64,
    meta_off: u64,
    inode_size: usize,
    xattr_blob: Vec<u8>,
    layout_kind: u8,
    inline_data: Vec<u8>,
    plain_data: Vec<u8>,
    dir_blocks: Vec<Vec<DirEnt>>,
    size: u64,
    rdev: u32,
    i_u: u32,
    data_blk: u32,
    zfile: Option<crate::erofs::zcompress::ZFile>,
    meta_rel: usize,
    extent_len: u64,
    extended: bool,
}

// ---------------------------------------------------------------------------
// Writer
// ---------------------------------------------------------------------------

pub fn write_image(tree: &Tree, out: &Path, o: &WriterOptions) -> Result<WriteStats> {
    if tree.nodes.is_empty() {
        return Err(DnaError::invalid("erofs writer: empty tree"));
    }
    let blksz = o.block_size.max(1024);
    let blkszbits = blksz.trailing_zeros() as u8;
    if (1u32 << blkszbits) != blksz {
        return Err(DnaError::invalid(format!(
            "erofs writer: block size {blksz} is not a power of two"
        )));
    }
    let walk = tree.walk();
    if walk.is_empty() {
        return Err(DnaError::invalid("erofs writer: walk is empty"));
    }
    let root_idx = walk[0];

    let resolve = |mut i: usize| -> usize {
        for _ in 0..tree.nodes.len() + 1 {
            match tree.nodes[i].link_target {
                Some(t) if t != i && t < tree.nodes.len() => i = t,
                _ => break,
            }
        }
        i
    };
    let mut canon_of: Vec<usize> = (0..tree.nodes.len()).map(&resolve).collect();
    canon_of[root_idx] = root_idx;

    let mut group_count: HashMap<usize, u64> = HashMap::new();
    for &c in &canon_of {
        *group_count.entry(c).or_insert(0) += 1;
    }

    // Compressed files are compressed during the layout pass so that
    // their zmap size is known when inode extents are reserved.
    //
    // mkerofs-parallel: files are read + compressed in parallel across
    // scoped worker threads (std only). Each file's compression is a
    // pure function of its bytes and the options (the LZ4HC encoder
    // state is per-thread and fully reset between calls), results are
    // collected by canonical index and consumed in walk order below,
    // so the output image is deterministic regardless of scheduling.
    //
    // erofs-check-cli: big files are compressed one at a time with
    // `compress_file_parallel`, which splits the file into independent
    // lcluster-aligned segments and compresses them on all cores. The
    // assembled bytes are identical to the serial `compress_file`
    // (asserted by `zcompress::tests::parallel_matches_serial`). This
    // is what makes a tree dominated by a few multi-hundred-MB files
    // use more than one core.
    let mut compressed: HashMap<usize, crate::erofs::zcompress::ZFile> = HashMap::new();
    if let Some(comp) = &o.compression {
        let zo = crate::erofs::zcompress::ZCompressOpts {
            alg: comp.alg,
            level: comp.level,
            blkszbits: blkszbits.into(),
            max_pcluster_blocks: comp.max_pcluster_blocks.max(1),
            zero_padding: true,
        };
        let mut tasks: Vec<usize> = Vec::new();
        for &idx in &walk {
            if canon_of[idx] != idx {
                continue;
            }
            if is_reg(tree.full_type_mode(idx)) {
                tasks.push(idx);
            }
        }
        let total_threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        // Big files: one file at a time, segments on all cores.
        // Small files: many files at a time, one core each.
        const BIG_FILE_BYTES: u64 = 8 << 20;
        let mut big: Vec<usize> = Vec::new();
        let mut small: Vec<usize> = Vec::new();
        for &idx in &tasks {
            if node_size_hint(tree, idx) >= BIG_FILE_BYTES {
                big.push(idx);
            } else {
                small.push(idx);
            }
        }
        for &idx in &big {
            let data = read_node_data(tree, idx)?;
            if (data.len() as u64) < blksz as u64 {
                continue;
            }
            if let Some(zf) =
                crate::erofs::zcompress::compress_file_parallel(&data, &zo, total_threads)?
            {
                compressed.insert(idx, zf);
            }
        }
        let compress_one = |idx: usize, zo: &crate::erofs::zcompress::ZCompressOpts| -> Result<Option<crate::erofs::zcompress::ZFile>> {
            let data = read_node_data(tree, idx)?;
            if (data.len() as u64) < blksz as u64 {
                return Ok(None);
            }
            crate::erofs::zcompress::compress_file(&data, zo)
        };
        let nthreads = total_threads.min(small.len().max(1));
        if nthreads <= 1 {
            for &idx in &small {
                if let Some(zf) = compress_one(idx, &zo)? {
                    compressed.insert(idx, zf);
                }
            }
        } else {
            let chunk_size = small.len().div_ceil(nthreads).max(1);
            let chunks: Vec<&[usize]> = small.chunks(chunk_size).collect();
            let results: Vec<Result<Vec<(usize, Option<crate::erofs::zcompress::ZFile>)>>> =
                std::thread::scope(|scope| {
                    let mut handles = Vec::with_capacity(chunks.len());
                    for chunk in chunks {
                        let zo_ref = &zo;
                        let compress_one_ref = &compress_one;
                        handles.push(scope.spawn(move || {
                            let mut outv: Vec<(usize, Option<crate::erofs::zcompress::ZFile>)> =
                                Vec::with_capacity(chunk.len());
                            for &idx in chunk.iter() {
                                let zf = compress_one_ref(idx, zo_ref)?;
                                outv.push((idx, zf));
                            }
                            Ok(outv)
                        }));
                    }
                    handles
                        .into_iter()
                        .map(|h| {
                            h.join().map_err(|_| {
                                DnaError::other("mkerofs compression thread panicked")
                            })?
                        })
                        .collect()
                });
            for res in results {
                for (idx, zf) in res? {
                    if let Some(zf) = zf {
                        compressed.insert(idx, zf);
                    }
                }
            }
        }
    }
    let any_big_pcluster = compressed.values().any(|z| z.big_pcluster);
    let use_compression = o.compression.is_some() && !compressed.is_empty();
    let alg = o.compression.as_ref().map(|c| c.alg).unwrap_or(0);
    let need_cfgs = use_compression && (alg != crate::erofs::zcompress::ALG_LZ4 || any_big_pcluster);

    // ---- Layout pass: assign nids and inode extents ----
    let mut layouts: Vec<Layout> = Vec::new();
    let mut nid_of: HashMap<usize, u64> = HashMap::new();
    let mut meta_cursor: u64 = 0;

    for &idx in &walk {
        if canon_of[idx] != idx {
            continue;
        }
        let node = &tree.nodes[idx];
        let mode = tree.full_type_mode(idx);
        let eff_mtime = if o.use_source_mtime { node.mtime } else { o.build_time };
        let eff_nsec = if o.use_source_mtime {
            node.mtime_nsec
        } else {
            o.build_time_nsec
        };
        let nlink: u64 = {
            let n = node.nlink as u64;
            if n > 0 {
                n
            } else {
                let g = group_count.get(&idx).copied().unwrap_or(1);
                if is_dir(mode) {
                    2
                } else {
                    g.max(1)
                }
            }
        };

        let xattr_blob = build_xattr_blob(&node.xattrs);
        let inode_size_guess = EROFS_INODE_COMPACT_SIZE;

        let mut layout_kind = FLAT_PLAIN;
        let mut inline_data: Vec<u8> = Vec::new();
        let mut plain_data: Vec<u8> = Vec::new();
        let mut dir_blocks: Vec<Vec<DirEnt>> = Vec::new();
        let mut size: u64 = 0;
        let zfile: Option<crate::erofs::zcompress::ZFile> = compressed.remove(&idx);

        if is_dir(mode) {
            let parent = if node.parent == idx || node.parent >= tree.nodes.len() {
                idx
            } else {
                node.parent
            };
            let parent_canon = canon_of[parent];
            let mut entries: Vec<DirEnt> = vec![
                DirEnt {
                    name: b".".to_vec(),
                    child: idx,
                    file_type: EROFS_FT_DIR,
                },
                DirEnt {
                    name: b"..".to_vec(),
                    child: parent_canon,
                    file_type: EROFS_FT_DIR,
                },
            ];
            for &ch in &node.children {
                if ch >= tree.nodes.len() {
                    continue;
                }
                let cc = canon_of[ch];
                entries.push(DirEnt {
                    name: tree.nodes[ch].name.clone(),
                    child: cc,
                    file_type: file_type_of(tree.full_type_mode(cc)),
                });
            }
            let (blocks, total) = pack_dir(entries, blksz as usize);
            size = total;
            let total_used: usize = blocks
                .iter()
                .map(|b| {
                    b.iter()
                        .map(|e| EROFS_DIRENT_SIZE + e.name.len())
                        .sum::<usize>()
                })
                .sum();
            let fits_single = blocks.len() == 1;
            if fits_single {
                let dummy: HashMap<usize, u64> = HashMap::new();
                let bytes = dir_block_bytes(&blocks[0], &dummy);
                let need = (inode_size_guess + xattr_blob.len() + bytes.len()) as u64;
                let start = align_up(meta_cursor, 32);
                let block_start = start / blksz as u64 * blksz as u64;
                if start + need as u64 <= block_start + blksz as u64
                    || align_up(start, blksz as u64) + need as u64
                        <= align_up(start, blksz as u64) + blksz as u64
                {
                    layout_kind = FLAT_INLINE;
                    dir_blocks = blocks;
                    inline_data = bytes;
                } else {
                    dir_blocks = blocks;
                }
            } else {
                dir_blocks = blocks;
            }
            let _ = total_used;
            if layout_kind == FLAT_PLAIN {
                plain_data = Vec::new();
            }
        } else if is_symlink(mode) {
            let target = read_node_data(tree, idx)?;
            size = target.len() as u64;
            layout_kind = FLAT_INLINE;
            inline_data = target;
        } else if is_special(mode) {
            layout_kind = FLAT_PLAIN;
        } else if is_reg(mode) {
            if zfile.is_some() {
                layout_kind = COMPRESSED_FULL;
                size = node.size;
                if let Some(d) = &node.data {
                    size = d.len() as u64;
                }
            } else {
                let data = read_node_data(tree, idx)?;
                size = data.len() as u64;
                let inode_guess = inode_size_guess + xattr_blob.len();
                let start = align_up(meta_cursor, 32);
                let aligned_start = if start + inode_guess as u64 + data.len() as u64
                    > ((start / blksz as u64) + 1) * blksz as u64
                    && !data.is_empty()
                {
                    align_up(start, blksz as u64)
                } else {
                    start
                };
                let block_end = (aligned_start / blksz as u64 + 1) * blksz as u64;
                if o.inline_data
                    && !data.is_empty()
                    && aligned_start as usize + inode_guess + data.len() <= block_end as usize
                {
                    layout_kind = FLAT_INLINE;
                    inline_data = data;
                } else {
                    layout_kind = FLAT_PLAIN;
                    plain_data = data;
                    if plain_data.is_empty() {
                        size = 0;
                    }
                }
            }
        } else {
            layout_kind = FLAT_PLAIN;
        }

        if is_reg(mode) && layout_kind == COMPRESSED_FULL {
            if let Some(zf) = &zfile {
                if node.data.is_none() && node.src.is_none() {
                    size = node.size;
                } else if let Some(d) = &node.data {
                    size = d.len() as u64;
                }
                let _ = zf;
            }
        }

        let fits_compact = node.uid <= 0xFFFF
            && node.gid <= 0xFFFF
            && size <= u32::MAX as u64
            && nlink <= 0xFFFF
            && eff_mtime == o.build_time
            && eff_mtime <= u32::MAX as u64
            && (eff_nsec == o.build_time_nsec || eff_mtime == o.build_time);
        let extended = if o.force_extended {
            true
        } else if o.force_compact {
            !fits_compact
        } else {
            !fits_compact
        };
        let inode_size = if extended {
            EROFS_INODE_EXTENDED_SIZE
        } else {
            EROFS_INODE_COMPACT_SIZE
        };

        let mut start = align_up(meta_cursor, 32);
        let base_len = inode_size + xattr_blob.len();
        if layout_kind == FLAT_INLINE && !inline_data.is_empty() {
            let block_end = (start / blksz as u64 + 1) * blksz as u64;
            if start + (base_len + inline_data.len()) as u64 > block_end {
                let ns = align_up(start, blksz as u64);
                if ns + (base_len + inline_data.len()) as u64
                    <= ns + blksz as u64
                {
                    start = ns;
                }
            }
        }

        let mut meta_rel: usize = 0;
        let mut extent_len = (base_len + inline_data.len()) as u64;
        if layout_kind == COMPRESSED_FULL {
            if let Some(zf) = &zfile {
                meta_rel = align_up(base_len as u64, 8) as usize;
                extent_len = meta_rel as u64 + zf.meta.len() as u64;
            }
        }

        let nid = start / 32;
        nid_of.insert(idx, nid);
        meta_cursor = start + align_up(extent_len, 32);

        layouts.push(Layout {
            canon: idx,
            nid,
            meta_off: start,
            inode_size,
            xattr_blob,
            layout_kind,
            inline_data,
            plain_data,
            dir_blocks,
            size,
            rdev: if is_special(mode) { node_rdev(tree, idx) } else { 0 },
            i_u: 0,
            data_blk: 0,
            zfile,
            meta_rel,
            extent_len,
            extended,
        });
        let _ = nlink;
    }

    let root_nid = nid_of
        .get(&canon_of[root_idx])
        .copied()
        .unwrap_or(0);
    let meta_blkaddr: u32 = 1;
    let meta_bytes = meta_cursor;
    let mut next_blk: u64 = meta_blkaddr as u64 + align_up(meta_bytes, blksz as u64) / blksz as u64;

    // ---- Data allocation pass ----
    let mut compressed_files: u64 = 0;
    for lay in layouts.iter_mut() {
        let mode = tree.full_type_mode(lay.canon);
        if lay.layout_kind == COMPRESSED_FULL {
            if let Some(zf) = &mut lay.zfile {
                let base = next_blk as u32;
                zf.relocate(base);
                lay.i_u = zf.nblocks;
                lay.data_blk = base;
                next_blk += zf.nblocks as u64;
                compressed_files += 1;
            }
        } else if lay.layout_kind == FLAT_PLAIN && (is_reg(mode) || is_symlink(mode)) {
            if lay.size > 0 {
                let nblocks = align_up(lay.size, blksz as u64) / blksz as u64;
                lay.data_blk = next_blk as u32;
                lay.i_u = next_blk as u32;
                next_blk += nblocks;
            }
        } else if lay.layout_kind == FLAT_PLAIN && is_dir(mode) {
            let nblocks = lay.dir_blocks.len() as u64;
            lay.data_blk = next_blk as u32;
            lay.i_u = next_blk as u32;
            next_blk += nblocks;
        } else if is_special(mode) {
            lay.i_u = lay.rdev;
        }
    }

    let total_blocks = next_blk;
    let feature_incompat: u32 = if !use_compression {
        0
    } else {
        let mut f = INCOMPAT_ZERO_PADDING;
        if need_cfgs {
            f |= INCOMPAT_COMPR_CFGS;
        }
        if any_big_pcluster {
            f |= INCOMPAT_BIG_PCLUSTER;
        }
        f
    };

    // ---- Build image in memory ----
    let mut image = vec![0u8; (total_blocks as usize) * blksz as usize];
    let meta_base = meta_blkaddr as usize * blksz as usize;

    for lay in &layouts {
        let node = &tree.nodes[lay.canon];
        let mode = tree.full_type_mode(lay.canon);
        let eff_mtime = if o.use_source_mtime { node.mtime } else { o.build_time };
        let eff_nsec = if o.use_source_mtime {
            node.mtime_nsec
        } else {
            o.build_time_nsec
        };
        let nlink: u64 = {
            let n = node.nlink as u64;
            if n > 0 {
                n
            } else if is_dir(mode) {
                2
            } else {
                group_count.get(&lay.canon).copied().unwrap_or(1).max(1)
            }
        };
        let format = crate::erofs::make_inode_format(lay.extended, lay.layout_kind);
        let icount = xattr_icount(lay.xattr_blob.len());
        let pos = meta_base + lay.meta_off as usize;

        if lay.extended {
            let mut ino = InodeExtended {
                xattr_icount: icount,
                mode: mode as u16,
                nlink: nlink as u16,
                format,
                reserved2: 0,
                uid: node.uid,
                gid: node.gid,
                mtime: eff_mtime,
                mtime_nsec: eff_nsec as u64,
                rdev: (lay.rdev & 0xFFFF) as u16,
                compressed_blocks: lay.i_u,
                ..Default::default()
            };
            ino.set_size(lay.size);
            let b = ino.to_bytes();
            image[pos..pos + b.len()].copy_from_slice(&b);
        } else {
            let mut ino = InodeCompact {
                xattr_icount: icount,
                mode: mode as u16,
                nlink: nlink as u16,
                uid: node.uid,
                gid: node.gid,
                mtime: eff_mtime as u32,
                mtime_nsec: eff_nsec,
                format,
                reserved: 0,
                compressed_blocks: lay.i_u,
                ..Default::default()
            };
            if is_special(mode) {
                ino.size_low = (lay.rdev & 0xFFFF) as u16;
                ino.rdev_or_size_high = ((lay.rdev >> 16) & 0xFFFF) as u16;
                if ino.compressed_blocks == 0 {
                    ino.compressed_blocks = lay.rdev;
                }
            } else {
                ino.set_size(lay.size);
            }
            let b = ino.to_bytes();
            image[pos..pos + b.len()].copy_from_slice(&b);
        }

        let xpos = pos + lay.inode_size;
        if !lay.xattr_blob.is_empty() {
            image[xpos..xpos + lay.xattr_blob.len()].copy_from_slice(&lay.xattr_blob);
        }

        match lay.layout_kind {
            FLAT_INLINE => {
                let dpos = xpos + lay.xattr_blob.len();
                if is_dir(mode) {
                    let bytes = dir_block_bytes(&lay.dir_blocks[0], &nid_of);
                    image[dpos..dpos + bytes.len()].copy_from_slice(&bytes);
                } else {
                    image[dpos..dpos + lay.inline_data.len()]
                        .copy_from_slice(&lay.inline_data);
                }
            }
            COMPRESSED_FULL => {
                if let Some(zf) = &lay.zfile {
                    let mpos = pos + lay.meta_rel;
                    image[mpos..mpos + zf.meta.len()].copy_from_slice(&zf.meta);
                    let dpos = lay.data_blk as usize * blksz as usize;
                    image[dpos..dpos + zf.data.len()].copy_from_slice(&zf.data);
                }
            }
            _ => {
                if is_dir(mode) {
                    for (i, block) in lay.dir_blocks.iter().enumerate() {
                        let bytes = dir_block_bytes(block, &nid_of);
                        let dpos =
                            lay.data_blk as usize * blksz as usize + i * blksz as usize;
                        image[dpos..dpos + bytes.len()].copy_from_slice(&bytes);
                    }
                } else if lay.data_blk != 0 || lay.i_u != 0 {
                    let dpos = lay.data_blk as usize * blksz as usize;
                    let n = lay.plain_data.len().min(
                        (total_blocks as usize * blksz as usize).saturating_sub(dpos),
                    );
                    if n > 0 {
                        image[dpos..dpos + n].copy_from_slice(&lay.plain_data[..n]);
                    }
                }
            }
        }
    }

    // ---- Superblock (checksum last) ----
    let mut sb = SuperBlock {
        feature_compat: SB_CHKSUM,
        blkszbits,
        extslots: 0,
        root_nid: root_nid as u16,
        inos: layouts.len() as u64,
        build_time: o.build_time,
        build_time_nsec: o.build_time_nsec,
        blocks: total_blocks as u32,
        meta_blkaddr,
        xattr_blkaddr: 0,
        uuid: o.uuid,
        feature_incompat,
        u: if need_cfgs { 1u16 << alg } else { 0 },
        ..Default::default()
    };
    let vn = o.volume_name.as_bytes();
    let vn_len = vn.len().min(16);
    sb.volume_name[..vn_len].copy_from_slice(&vn[..vn_len]);

    let sb_bytes = sb.to_bytes();
    image[EROFS_SUPER_OFFSET..EROFS_SUPER_OFFSET + EROFS_SUPER_BLOCK_SIZE]
        .copy_from_slice(&sb_bytes);

    if need_cfgs {
        let comp = o.compression.as_ref().unwrap();
        let mut cfg: Vec<u8> = Vec::new();
        match alg {
            crate::erofs::zcompress::ALG_LZ4 => {
                cfg.extend_from_slice(&14u16.to_le_bytes());
                cfg.extend_from_slice(&0u16.to_le_bytes());
                let mp = comp.max_pcluster_blocks.max(1).min(u16::MAX as u32) as u16;
                cfg.extend_from_slice(&mp.to_le_bytes());
                cfg.extend_from_slice(&[0u8; 10]);
            }
            crate::erofs::zcompress::ALG_LZMA => {
                cfg.extend_from_slice(&14u16.to_le_bytes());
                cfg.extend_from_slice(
                    &crate::erofs::zcompress::LZMA_DICT_SIZE.to_le_bytes(),
                );
                cfg.extend_from_slice(&0u16.to_le_bytes());
                cfg.extend_from_slice(&[0u8; 8]);
            }
            crate::erofs::zcompress::ALG_DEFLATE => {
                cfg.extend_from_slice(&6u16.to_le_bytes());
                cfg.push(15);
                cfg.extend_from_slice(&[0u8; 5]);
            }
            crate::erofs::zcompress::ALG_ZSTD => {
                cfg.extend_from_slice(&6u16.to_le_bytes());
                cfg.push(0);
                cfg.push(13);
                cfg.extend_from_slice(&[0u8; 4]);
            }
            _ => {}
        }
        let at = EROFS_SUPER_OFFSET + EROFS_SUPER_BLOCK_SIZE;
        image[at..at + cfg.len()].copy_from_slice(&cfg);
    }

    let cksum = crc32c(!0u32, &image[EROFS_SUPER_OFFSET..blksz as usize]);
    image[EROFS_SUPER_OFFSET + 4..EROFS_SUPER_OFFSET + 8]
        .copy_from_slice(&cksum.to_le_bytes());
    sb.checksum = cksum;
    let _ = sb;

    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(out, &image)?;
    let _ = PathBuf::new();

    Ok(WriteStats {
        inodes: layouts.len() as u64,
        blocks: total_blocks,
        compressed_files,
    })
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn opts(comp: Option<Compression>) -> WriterOptions {
        WriterOptions {
            block_size: 4096,
            build_time: 1_700_000_000,
            build_time_nsec: 0,
            uuid: [7u8; 16],
            volume_name: "test".to_string(),
            inline_data: true,
            force_extended: false,
            force_compact: false,
            compression: comp,
            use_source_mtime: false,
        }
    }

    fn pseudo_random(n: usize, seed: u32) -> Vec<u8> {
        let mut x = seed.max(1);
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            v.push((x >> 24) as u8);
        }
        v
    }

    fn collect(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        fn walk(d: &Path, base: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
            for e in std::fs::read_dir(d).unwrap() {
                let e = e.unwrap();
                let p = e.path();
                // Platform-independent key: join path components with
                // `/` (never the host separator, `\` on Windows).
                let rel = p
                    .strip_prefix(base)
                    .unwrap()
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                let ft = e.file_type().unwrap();
                if ft.is_dir() {
                    out.insert(format!("{rel}/"), Vec::new());
                    walk(&p, base, out);
                } else if ft.is_symlink() {
                    let t = std::fs::read_link(&p).unwrap();
                    let target = t.to_string_lossy().replace('\\', "/");
                    out.insert(format!("link:{rel}"), target.into_bytes());
                } else if ft.is_file() {
                    out.insert(rel, std::fs::read(&p).unwrap());
                }
            }
        }
        walk(dir, dir, &mut out);
        out
    }

    fn build_tree() -> (tempfile::TempDir, Tree) {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir_all(src.join("dir1/sub")).unwrap();
        std::fs::create_dir_all(src.join("many")).unwrap();
        std::fs::write(src.join("dir1/hello.txt"), b"hello erofs").unwrap();
        std::fs::write(src.join("dir1/sub/deep.txt"), b"deep").unwrap();
        for i in 0..400 {
            std::fs::write(src.join(format!("many/f{i:03}.txt")), format!("file {i}")).unwrap();
        }
        let mut big = Vec::new();
        while big.len() < 3 * 1024 * 1024 {
            big.extend_from_slice(b"compressible-pattern-0123456789");
        }
        big.truncate(3 * 1024 * 1024);
        std::fs::write(src.join("big.bin"), &big).unwrap();
        std::fs::write(src.join("rand.bin"), pseudo_random(1024 * 1024, 0x1234)).unwrap();
        std::fs::write(src.join("tail.bin"), vec![b'A'; 5000]).unwrap();
        std::fs::write(src.join("empty"), b"").unwrap();
        // Hard links work on Unix and Windows; create unconditionally so
        // the hardcopy assertion is platform-independent (fstree dedupes
        // via dev/ino on Unix and file-index on Windows).
        std::fs::hard_link(src.join("dir1/hello.txt"), src.join("dir1/hardcopy.txt")).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("hello.txt", src.join("dir1/shortlink")).unwrap();
            let long_target = "a".repeat(80);
            std::os::unix::fs::symlink(&long_target, src.join("longlink")).unwrap();
            let _ = std::process::Command::new("mknod")
                .arg(src.join("null"))
                .arg("c")
                .arg("1")
                .arg("3")
                .status();
        }
        let sopts = crate::fstree::ScanOptions {
            mount_point: "/".to_string(),
            fs_config: None,
            file_contexts: None,
            timestamp: Some(1_700_000_000),
            preserve_mtime: false,
            all_root: false,
            force_uid: None,
            force_gid: None,
            uid_offset: 0,
            gid_offset: 0,
            exclude_paths: Vec::new(),
            exclude_regex: Vec::new(),
        };
        let (mut tree, _report) = crate::fstree::scan(&src, &sopts).unwrap();
        for node in tree.nodes.iter_mut() {
            if node.name == b"hello.txt" {
                node.xattrs.push((
                    "security.selinux".to_string(),
                    b"u:object_r:test:s0\0".to_vec(),
                ));
                node.xattrs.push((
                    "security.capability".to_string(),
                    vec![0u8; 24],
                ));
            }
        }
        (tmp, tree)
    }

    fn roundtrip(tree: &Tree, comp: Option<Compression>, tag: &str) -> (PathBuf, BTreeMap<String, Vec<u8>>) {
        let dir = tempfile::tempdir().unwrap();
        let img = dir.path().join(format!("{tag}.img"));
        let stats = write_image(tree, &img, &opts(comp)).unwrap();
        assert!(stats.inodes > 0 && stats.blocks > 0);
        let bytes = std::fs::read(&img).unwrap();
        assert_eq!(bytes.len() % 4096, 0);
        let sb = SuperBlock::parse(&bytes[1024..1024 + 128]).unwrap();
        assert_eq!(sb.blocks as usize * 4096, bytes.len());
        assert!(sb.has_sb_chksum());
        let mut zeroed = bytes[..4096].to_vec();
        zeroed[1028..1032].copy_from_slice(&0u32.to_le_bytes());
        let expect = crc32c(!0u32, &zeroed[1024..4096]);
        assert_eq!(expect, sb.checksum);
        let outdir = dir.path().join("out");
        std::fs::create_dir_all(&outdir).unwrap();
        crate::erofs::extract::extract(&img, &outdir).unwrap();
        let extract_root = outdir.join(img.file_stem().unwrap());
        let got = collect(&extract_root);
        let size_path = img.clone();
        let _ = std::mem::forget(dir);
        (size_path, got)
    }

    #[test]
    fn uncompressed_roundtrip() {
        let (_tmp, tree) = build_tree();
        let (_img, got) = roundtrip(&tree, None, "plain");
        assert_eq!(got.get("dir1/hello.txt").map(|v| v.as_slice()), Some(b"hello erofs".as_slice()));
        assert_eq!(got.get("dir1/hardcopy.txt").map(|v| v.as_slice()), Some(b"hello erofs".as_slice()));
        assert_eq!(got.get("empty").map(|v| v.len()), Some(0));
        assert_eq!(got.get("tail.bin").map(|v| v.len()), Some(5000));
        assert_eq!(got.get("big.bin").map(|v| v.len()), Some(3 * 1024 * 1024));
        assert_eq!(got.get("rand.bin").map(|v| v.len()), Some(1024 * 1024));
        #[cfg(unix)]
        {
            assert!(got.contains_key("link:longlink"));
            assert!(got.contains_key("link:dir1/shortlink"));
        }
        let many = got.keys().filter(|k| k.starts_with("many/f")).count();
        assert_eq!(many, 400);
    }

    #[test]
    fn compressed_roundtrip_each_alg() {
        let (_tmp, tree) = build_tree();
        let (plain_img, plain) = roundtrip(&tree, None, "plain2");
        let plain_size = std::fs::metadata(&plain_img).unwrap().len();
        for (alg, name) in [
            (crate::erofs::zcompress::ALG_LZ4, "lz4"),
            (crate::erofs::zcompress::ALG_LZMA, "lzma"),
            (crate::erofs::zcompress::ALG_DEFLATE, "deflate"),
            (crate::erofs::zcompress::ALG_ZSTD, "zstd"),
        ] {
            let comp = Compression {
                alg,
                level: None,
                max_pcluster_blocks: 0,
            };
            let (img, got) = roundtrip(&tree, Some(comp), name);
            assert_eq!(got, plain, "alg {name} roundtrip mismatch");
            let size = std::fs::metadata(&img).unwrap().len();
            assert!(size < plain_size, "alg {name}: {size} !< plain {plain_size}");
        }
        let comp = Compression {
            alg: crate::erofs::zcompress::ALG_LZ4,
            level: None,
            max_pcluster_blocks: 4,
        };
        let (img, got) = roundtrip(&tree, Some(comp), "lz4p4");
        assert_eq!(got, plain);
        assert!(std::fs::metadata(&img).unwrap().len() < plain_size);
    }
}
