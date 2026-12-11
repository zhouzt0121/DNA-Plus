use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use super::{
    compat, incompat, ro_compat, DirEntry as RawDirEntry, Extent, ExtentHeader, ExtentIdx,
    GroupDesc, Inode, Superblock, EXT4_EXTENTS_FL, EXT4_HUGE_FILE_FL, EXT4_INLINE_DATA_FL,
    EXTENT_MAGIC, XATTR_MAGIC,
};
use crate::{DnaError, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub inode: u32,
    pub name: String,
    pub name_bytes: Vec<u8>,
    pub file_type: u8,
}

pub struct Ext4Reader {
    file: Mutex<File>,
    file_len: u64,
    sb: Superblock,
    block_size: u32,
    desc_size: usize,
    inode_size: u16,
    warned_eof: AtomicBool,
}

fn align4(v: usize) -> usize {
    (v + 3) & !3
}
fn u16le(b: &[u8], o: usize) -> u16 {
    if o + 2 > b.len() {
        0
    } else {
        u16::from_le_bytes([b[o], b[o + 1]])
    }
}
fn u32le(b: &[u8], o: usize) -> u32 {
    if o + 4 > b.len() {
        0
    } else {
        u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    }
}

impl Ext4Reader {
    pub fn open(path: &Path) -> Result<Ext4Reader> {
        let mut file = File::open(path)?;
        let file_len = file.metadata()?.len();
        file.seek(SeekFrom::Start(1024))?;
        let mut buf = vec![0u8; 1024];
        let mut read = 0usize;
        while read < buf.len() {
            match file.read(&mut buf[read..]) {
                Ok(0) => break,
                Ok(n) => read += n,
                Err(e) => return Err(e.into()),
            }
        }
        if read < 512 {
            return Err(DnaError::format("file too short for ext4 superblock"));
        }
        let sb = Superblock::parse(&buf)?;
        if sb.magic != super::EXT4_SUPER_MAGIC {
            return Err(DnaError::format(format!(
                "bad ext4 magic {:#x} at superblock+0x38 (file offset {}) log_block_size={} first_data_block={} feature_incompat={:#x}",
                sb.magic, 1024 + 0x38, sb.log_block_size, sb.first_data_block, sb.feature_incompat
            )));
        }
        let block_size = 1024u32 << sb.log_block_size;
        if block_size == 0 || !block_size.is_power_of_two() {
            return Err(DnaError::format("bad block size"));
        }
        let desc_size = if sb.is_64bit() {
            if sb.desc_size >= 64 {
                sb.desc_size as usize
            } else {
                64
            }
        } else {
            32
        };
        let inode_size = sb.inode_size_resolved();
        let reader = Ext4Reader {
            file: Mutex::new(file),
            file_len,
            sb,
            block_size,
            desc_size,
            inode_size,
            warned_eof: AtomicBool::new(false),
        };
        Ok(reader)
    }

    pub fn superblock(&self) -> &Superblock {
        &self.sb
    }
    pub fn block_size(&self) -> u32 {
        self.block_size
    }
    pub fn inode_size(&self) -> u16 {
        self.inode_size
    }
    pub fn desc_size(&self) -> usize {
        self.desc_size
    }

    fn warn_eof_once(&self) {
        if !self.warned_eof.swap(true, Ordering::SeqCst) {
            eprintln!("extract: warning: image shorter than filesystem size; reading zeros beyond EOF");
        }
    }

    fn read_at(&self, mut offset: u64, buf: &mut [u8]) -> Result<()> {
        if buf.is_empty() {
            return Ok(());
        }
        let mut filled = 0usize;
        {
            let mut f = self.file.lock().unwrap();
            f.seek(SeekFrom::Start(offset))?;
            while filled < buf.len() {
                if offset >= self.file_len {
                    break;
                }
                match f.read(&mut buf[filled..]) {
                    Ok(0) => break,
                    Ok(n) => {
                        filled += n;
                        offset += n as u64;
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        }
        if filled < buf.len() {
            self.warn_eof_once();
            for b in &mut buf[filled..] {
                *b = 0;
            }
        }
        Ok(())
    }

    fn read_block(&self, block: u64) -> Result<Vec<u8>> {
        let mut v = vec![0u8; self.block_size as usize];
        self.read_at(block * self.block_size as u64, &mut v)?;
        Ok(v)
    }

    fn group_desc(&self, group: u32) -> Result<GroupDesc> {
        let bs = self.block_size as u64;
        let descs_per_block = (self.block_size as usize / self.desc_size).max(1) as u64;
        let (block, off) = if self.sb.feature_incompat & incompat::META_BG != 0 {
            let bpg = if self.sb.blocks_per_group == 0 {
                32768
            } else {
                self.sb.blocks_per_group as u64
            };
            let meta_start = (group as u64 / descs_per_block) * descs_per_block;
            let group_block = self.sb.first_data_block as u64 + meta_start * bpg;
            let desc_block = group_block + 1;
            let idx = (group as u64 % descs_per_block) as usize;
            (desc_block, idx * self.desc_size)
        } else {
            let start_block = self.sb.first_data_block as u64 + 1;
            let total = group as u64 * self.desc_size as u64;
            (
                start_block + total / bs,
                (total % bs) as usize,
            )
        };
        let mut buf = vec![0u8; self.desc_size];
        self.read_at(block * bs + off as u64, &mut buf)?;
        GroupDesc::parse(&buf, self.desc_size)
    }

    fn read_inode_raw(&self, ino: u32) -> Result<Vec<u8>> {
        if ino == 0 || self.sb.inodes_per_group == 0 {
            return Err(DnaError::invalid("bad inode number"));
        }
        let group = (ino - 1) / self.sb.inodes_per_group;
        let index = (ino - 1) % self.sb.inodes_per_group;
        let gd = self.group_desc(group)?;
        let byte_off = index as u64 * self.inode_size as u64;
        let block = gd.inode_table + byte_off / self.block_size as u64;
        let off_in_block = (byte_off % self.block_size as u64) as usize;
        let mut buf = vec![0u8; self.inode_size as usize];
        // inode may straddle block boundary in theory; read linearly
        self.read_at(block * self.block_size as u64 + off_in_block as u64, &mut buf)?;
        Ok(buf)
    }

    pub fn read_inode(&self, ino: u32) -> Result<Inode> {
        let raw = self.read_inode_raw(ino)?;
        Inode::parse(&raw)
    }

    fn block_u32s(&self, block: u64) -> Result<Vec<u32>> {
        if block == 0 {
            return Ok(vec![0; (self.block_size / 4) as usize]);
        }
        let data = self.read_block(block)?;
        let mut v = Vec::with_capacity(data.len() / 4);
        for i in 0..data.len() / 4 {
            v.push(u32le(&data, i * 4));
        }
        Ok(v)
    }

    fn legacy_map(&self, inode: &Inode, logical: u64) -> Result<Option<u64>> {
        let ppb = (self.block_size / 4) as u64;
        let direct = |idx: u64| -> u64 {
            if idx < 15 {
                u32le(&inode.i_block, idx as usize * 4) as u64
            } else {
                0
            }
        };
        if logical < 12 {
            let b = direct(logical);
            return Ok(if b == 0 { None } else { Some(b) });
        }
        let mut l = logical - 12;
        if l < ppb {
            let ptr = direct(12);
            if ptr == 0 {
                return Ok(None);
            }
            let arr = self.block_u32s(ptr)?;
            let b = arr.get(l as usize).copied().unwrap_or(0) as u64;
            return Ok(if b == 0 { None } else { Some(b) });
        }
        l -= ppb;
        if l < ppb * ppb {
            let ptr = direct(13);
            if ptr == 0 {
                return Ok(None);
            }
            let arr = self.block_u32s(ptr)?;
            let idx1 = (l / ppb) as usize;
            let idx2 = (l % ppb) as usize;
            let p2 = arr.get(idx1).copied().unwrap_or(0) as u64;
            if p2 == 0 {
                return Ok(None);
            }
            let arr2 = self.block_u32s(p2)?;
            let b = arr2.get(idx2).copied().unwrap_or(0) as u64;
            return Ok(if b == 0 { None } else { Some(b) });
        }
        l -= ppb * ppb;
        if l < ppb * ppb * ppb {
            let ptr = direct(14);
            if ptr == 0 {
                return Ok(None);
            }
            let arr = self.block_u32s(ptr)?;
            let idx1 = (l / (ppb * ppb)) as usize;
            let rem = l % (ppb * ppb);
            let idx2 = (rem / ppb) as usize;
            let idx3 = (rem % ppb) as usize;
            let p2 = arr.get(idx1).copied().unwrap_or(0) as u64;
            if p2 == 0 {
                return Ok(None);
            }
            let arr2 = self.block_u32s(p2)?;
            let p3 = arr2.get(idx2).copied().unwrap_or(0) as u64;
            if p3 == 0 {
                return Ok(None);
            }
            let arr3 = self.block_u32s(p3)?;
            let b = arr3.get(idx3).copied().unwrap_or(0) as u64;
            return Ok(if b == 0 { None } else { Some(b) });
        }
        Ok(None)
    }

    fn extent_lookup(&self, logical: u64, buf: &[u8], depth_left: u32) -> Result<Option<u64>> {
        if depth_left == 0 || buf.len() < 12 {
            return Ok(None);
        }
        let hdr = ExtentHeader::parse(buf)?;
        if hdr.magic != EXTENT_MAGIC {
            return Err(DnaError::format("bad extent header magic"));
        }
        if hdr.depth == 0 {
            for i in 0..hdr.entries as usize {
                let off = 12 + i * 12;
                if off + 12 > buf.len() {
                    break;
                }
                let e = Extent::parse(&buf[off..off + 12])?;
                let raw_len = e.ee_len as u32;
                if raw_len == 0 {
                    continue;
                }
                let (len, uninit) = if raw_len > 32768 {
                    (raw_len - 32768, true)
                } else {
                    (raw_len, false)
                };
                let start_logical = e.ee_block as u64;
                if logical >= start_logical && logical < start_logical + len as u64 {
                    if uninit {
                        return Ok(None);
                    }
                    return Ok(Some(e.start() + (logical - start_logical)));
                }
            }
            Ok(None)
        } else {
            let mut chosen: Option<ExtentIdx> = None;
            for i in 0..hdr.entries as usize {
                let off = 12 + i * 12;
                if off + 12 > buf.len() {
                    break;
                }
                let idx = ExtentIdx::parse(&buf[off..off + 12])?;
                if logical >= idx.ei_block as u64 {
                    chosen = Some(idx);
                } else {
                    break;
                }
            }
            if let Some(idx) = chosen {
                let child = self.read_block(idx.leaf())?;
                self.extent_lookup(logical, &child, depth_left - 1)
            } else {
                Ok(None)
            }
        }
    }

    fn map_block(&self, inode: &Inode, logical: u64) -> Result<Option<u64>> {
        if inode.flags & EXT4_EXTENTS_FL != 0 {
            self.extent_lookup(logical, &inode.i_block, 6)
        } else {
            self.legacy_map(inode, logical)
        }
    }

    pub fn is_inline_data(&self, inode: &Inode) -> bool {
        inode.flags & EXT4_INLINE_DATA_FL != 0
    }

    fn inline_data_bytes(&self, inode: &Inode) -> Result<Vec<u8>> {
        let size = inode.size as usize;
        if size <= 60 {
            return Ok(inode.i_block[..size].to_vec());
        }
        let mut data = inode.i_block[..60].to_vec();
        // find system.data xattr without needing ino: use in-inode raw via xattr scan by temporary?
        // We need ino for ea_inode case; system.data is in-inode, stored in raw inode bytes.
        // Caller paths that need ino use inline_data_bytes_for; here fall back to scanning
        // via file_acl-independent helper is not possible, so return padded zeros if missing.
        // The main inline paths go through read_file_to_ino / read_dir / read_symlink which
        // use the ino-aware variant when available. To keep this helper useful, try zero pad.
        let _ = &mut data;
        if data.len() < size {
            data.resize(size, 0);
        }
        Ok(data)
    }

    fn inline_data_for(&self, ino: u32, inode: &Inode) -> Result<Vec<u8>> {
        let size = inode.size as usize;
        if size <= 60 {
            return Ok(inode.i_block[..size].to_vec());
        }
        let mut data = inode.i_block[..60].to_vec();
        let xs = self.xattrs(ino, inode).unwrap_or_default();
        let mut found_names: Vec<String> = Vec::new();
        let mut found = false;
        for (name, val) in xs {
            found_names.push(name.clone());
            if name == "system.data" {
                data.extend_from_slice(&val);
                found = true;
                break;
            }
        }
        if !found || data.len() < size {
            return Err(DnaError::format(format!(
                "inline_data: inode {} size {} (>60) but system.data xattr {} (have {} bytes from i_block+xattr, xattrs present: {:?}, extra_isize={} inode_size={})",
                ino,
                size,
                if found { "too short" } else { "missing" },
                data.len(),
                found_names,
                inode.extra_isize,
                self.inode_size
            )));
        }
        data.truncate(size);
        Ok(data)
    }

    pub fn read_file_to<W: Write>(&self, inode: &Inode, w: &mut W) -> Result<u64> {
        // Without ino we cannot fetch in-inode xattr remainder reliably for >60,
        // but extract path uses read_file_to_ino. For direct callers with <=60 or
        // non-inline this is exact; for >60 inline we attempt the ino-less pad
        // only if xattr lookup impossible. Extract uses ino-aware version.
        self.read_file_to_inner(None, inode, w)
    }

    pub fn read_file_to_ino<W: Write>(&self, ino: u32, inode: &Inode, w: &mut W) -> Result<u64> {
        self.read_file_to_inner(Some(ino), inode, w)
    }

    fn read_file_to_inner<W: Write>(&self, ino: Option<u32>, inode: &Inode, w: &mut W) -> Result<u64> {
        if self.is_inline_data(inode) {
            let data = if let Some(i) = ino {
                self.inline_data_for(i, inode)?
            } else {
                // try to recover system.data via raw scan is impossible without ino;
                // inline >60 via this API will be zero-padded (extract uses ino variant)
                self.inline_data_bytes(inode)?
            };
            w.write_all(&data)?;
            return Ok(data.len() as u64);
        }
        let size = inode.size;
        let bs = self.block_size as u64;
        let mut remaining = size;
        let mut logical: u64 = 0;
        let mut written: u64 = 0;
        let zero_block = vec![0u8; self.block_size as usize];
        while remaining > 0 {
            let chunk = remaining.min(bs) as usize;
            match self.map_block(inode, logical)? {
                Some(block) => {
                    let data = self.read_block(block)?;
                    w.write_all(&data[..chunk])?;
                }
                None => {
                    w.write_all(&zero_block[..chunk])?;
                }
            }
            written += chunk as u64;
            remaining -= chunk as u64;
            logical += 1;
        }
        Ok(written)
    }

    pub fn read_all(&self, inode: &Inode) -> Result<Vec<u8>> {
        let mut v = Vec::new();
        self.read_file_to(inode, &mut v)?;
        Ok(v)
    }
    pub fn read_all_ino(&self, ino: u32, inode: &Inode) -> Result<Vec<u8>> {
        let mut v = Vec::new();
        self.read_file_to_ino(ino, inode, &mut v)?;
        Ok(v)
    }

    pub fn is_fast_symlink(&self, inode: &Inode) -> bool {
        if inode.size >= 60 {
            return false;
        }
        if self.is_inline_data(inode) {
            return false;
        }
        let ea_sectors: u64 = if inode.file_acl != 0 {
            if inode.flags & EXT4_HUGE_FILE_FL != 0 || self.sb.feature_ro_compat & ro_compat::HUGE_FILE != 0 && inode.flags & EXT4_HUGE_FILE_FL != 0 {
                1
            } else if inode.flags & EXT4_HUGE_FILE_FL != 0 {
                1
            } else {
                (self.block_size / 512) as u64
            }
        } else {
            0
        };
        // huge_file: i_blocks in fs-block units
        let effective = if inode.flags & EXT4_HUGE_FILE_FL != 0 {
            let ea_blocks: u64 = if inode.file_acl != 0 { 1 } else { 0 };
            inode.blocks.saturating_sub(ea_blocks)
        } else {
            inode.blocks.saturating_sub(ea_sectors)
        };
        effective == 0
    }

    pub fn read_symlink_bytes(&self, ino: u32, inode: &Inode) -> Result<Vec<u8>> {
        if self.is_inline_data(inode) {
            let mut d = self.inline_data_for(ino, inode)?;
            d.truncate(inode.size as usize);
            // Symlink targets are i_size bytes and never contain NUL padding.
            if let Some(end) = d.iter().position(|&b| b == 0) {
                d.truncate(end);
            }
            return Ok(d);
        }
        if self.is_fast_symlink(inode) {
            let n = (inode.size as usize).min(60);
            return Ok(inode.i_block[..n].to_vec());
        }
        let mut v = Vec::new();
        self.read_file_to_ino(ino, inode, &mut v)?;
        v.truncate(inode.size as usize);
        Ok(v)
    }
    pub fn read_symlink(&self, ino: u32, inode: &Inode) -> Result<String> {
        let b = self.read_symlink_bytes(ino, inode)?;
        Ok(String::from_utf8_lossy(&b).into_owned())
    }

    fn parse_dir_entries(&self, data: &[u8], start: usize, out: &mut Vec<DirEntry>) {
        let filetype = self.sb.feature_incompat & incompat::FILETYPE != 0;
        let mut off = start;
        while off + 8 <= data.len() {
            let raw = match RawDirEntry::parse(&data[off..], filetype) {
                Ok(r) => r,
                Err(_) => break,
            };
            if raw.rec_len < 8 || raw.rec_len as usize % 4 != 0 {
                break;
            }
            let rec = raw.rec_len as usize;
            if raw.inode != 0 {
                let nl = raw.name_len as usize;
                if 8 + nl <= rec && off + 8 + nl <= data.len() {
                    let name_bytes = data[off + 8..off + 8 + nl].to_vec();
                    out.push(DirEntry {
                        inode: raw.inode,
                        name: String::from_utf8_lossy(&name_bytes).into_owned(),
                        name_bytes,
                        file_type: raw.file_type,
                    });
                }
            }
            off += rec;
        }
    }

    pub fn read_dir(&self, inode: &Inode) -> Result<Vec<DirEntry>> {
        self.read_dir_ino(0, inode)
    }
    pub fn read_dir_ino(&self, ino: u32, inode: &Inode) -> Result<Vec<DirEntry>> {
        let mut out = Vec::new();
        if self.is_inline_data(inode) {
            let data = if ino != 0 {
                self.inline_data_for(ino, inode)?
            } else {
                self.inline_data_bytes(inode)?
            };
            if data.len() >= 4 {
                self.parse_dir_entries(&data, 4, &mut out);
            }
            return Ok(out);
        }
        let size = inode.size;
        let bs = self.block_size as u64;
        if size == 0 {
            return Ok(out);
        }
        let blocks = (size + bs - 1) / bs;
        for logical in 0..blocks {
            if let Some(block) = self.map_block(inode, logical)? {
                let data = self.read_block(block)?;
                self.parse_dir_entries(&data, 0, &mut out);
            }
        }
        Ok(out)
    }

    fn xattr_prefix(index: u8) -> &'static str {
        match index {
            1 => "user.",
            2 => "system.posix_acl_access",
            3 => "system.posix_acl_default",
            4 => "trusted.",
            6 => "security.",
            7 => "system.",
            8 => "system.richacl",
            _ => "",
        }
    }

    fn collect_xattrs(
        &self,
        area: &[u8],
        header_len: usize,
        value_base: usize,
        out: &mut Vec<(String, Vec<u8>)>,
    ) -> Result<()> {
        // Block xattrs: 32-byte header, entries at +32, e_value_offs from area start (value_base=0).
        // Ibody xattrs: 4-byte header (magic only), entries at +4, e_value_offs from first entry (value_base=4).
        if area.len() < header_len + 16 {
            return Ok(());
        }
        if u32le(area, 0) != XATTR_MAGIC {
            return Ok(());
        }
        let mut pos = header_len;
        while pos + 16 <= area.len() {
            let name_len = area[pos] as usize;
            if name_len == 0 {
                break;
            }
            let idx = area[pos + 1];
            let voffs = u16le(area, pos + 2) as usize;
            let vinum = u32le(area, pos + 4);
            let vsize = u32le(area, pos + 8) as usize;
            if pos + 16 + name_len > area.len() {
                break;
            }
            let raw_name = &area[pos + 16..pos + 16 + name_len];
            let name_str = String::from_utf8_lossy(raw_name).into_owned();
            let prefix = Self::xattr_prefix(idx);
            let full = if idx == 2 || idx == 3 || idx == 8 {
                // prefixes already are full names for acl/richacl; e2fsprogs uses
                // prefix + name where name is empty for these. Keep behaviour:
                // if name empty use prefix else prefix+name? For acl, name_len usually 0
                // but loop breaks on 0 above; handle by using prefix when name empty.
                if name_str.is_empty() {
                    prefix.to_string()
                } else {
                    format!("{}{}", prefix, name_str)
                }
            } else {
                format!("{}{}", prefix, name_str)
            };
            let value: Vec<u8> = if vinum != 0 {
                match self.read_inode(vinum) {
                    Ok(vinode) => {
                        let mut d = self.read_all_ino(vinum, &vinode).unwrap_or_default();
                        d.truncate(vsize);
                        d
                    }
                    Err(_) => Vec::new(),
                }
            } else {
                let start = voffs + value_base;
                if start + vsize <= area.len() && vsize > 0 {
                    area[start..start + vsize].to_vec()
                } else if vsize == 0 {
                    Vec::new()
                } else if start < area.len() {
                    area[start..].to_vec()
                } else {
                    Vec::new()
                }
            };
            out.push((full, value));
            pos += align4(16 + name_len);
        }
        Ok(())
    }

    pub fn xattrs(&self, ino: u32, inode: &Inode) -> Result<Vec<(String, Vec<u8>)>> {
        let mut out = Vec::new();
        // in-inode: ext4_xattr_ibody_header is only the 4-byte magic at
        // 128+extra_isize; entries follow immediately and e_value_offs is
        // relative to the first entry. Scan (aligned) for the magic as a
        // fallback in case extra_isize semantics differ by a few bytes.
        if self.inode_size as usize > 128 {
            if let Ok(raw) = self.read_inode_raw(ino) {
                let extra = inode.extra_isize as usize;
                let candidate = 128 + extra;
                let mut start: Option<usize> = None;
                if candidate + 4 <= raw.len() && u32le(&raw, candidate) == XATTR_MAGIC {
                    start = Some(candidate);
                } else {
                    let mut off = 128usize;
                    while off + 4 <= raw.len() {
                        if u32le(&raw, off) == XATTR_MAGIC {
                            start = Some(off);
                            break;
                        }
                        off += 4;
                    }
                }
                if let Some(start) = start {
                    let area = &raw[start..];
                    let _ = self.collect_xattrs(area, 4, 4, &mut out);
                }
            }
        }
        // external EA block: 32-byte header, e_value_offs from block start
        if inode.file_acl != 0 {
            if let Ok(block_data) = self.read_block(inode.file_acl) {
                let _ = self.collect_xattrs(&block_data, 32, 0, &mut out);
            }
        }
        Ok(out)
    }

    pub fn security(&self, ino: u32, inode: &Inode) -> (Option<String>, u64) {
        let xs = self.xattrs(ino, inode).unwrap_or_default();
        let mut label: Option<String> = None;
        let mut caps: u64 = 0;
        for (name, val) in xs {
            if name == "security.selinux" {
                let mut v = val.clone();
                if v.last() == Some(&0) {
                    v.pop();
                }
                label = Some(String::from_utf8_lossy(&v).into_owned());
            } else if name == "security.capability" {
                caps = crate::fsmeta::parse_capability(&val);
            }
        }
        (label, caps)
    }

    // retained for compatibility with older internal callers
    #[allow(dead_code)]
    fn _compat_ref(&self) {
        let _ = compat::EXT_ATTR;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extent_roundtrip() {
        let h = ExtentHeader {
            magic: EXTENT_MAGIC,
            entries: 1,
            max: 3,
            depth: 0,
            generation: 0,
        };
        let b = h.to_bytes();
        let p = ExtentHeader::parse(&b).unwrap();
        assert_eq!(p, h);
    }
}
