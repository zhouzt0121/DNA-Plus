pub mod make;
pub mod unpack;

use crate::error::{DnaError, Result};
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom};

pub const LP_PARTITION_RESERVED_BYTES: u64 = 4096;
pub const LP_METADATA_GEOMETRY_SIZE: usize = 4096;
pub const LP_METADATA_GEOMETRY_MAGIC: u32 = 0x616c4467;
pub const LP_METADATA_HEADER_MAGIC: u32 = 0x414C5030;
pub const LP_HEADER_FLAG_VIRTUAL_AB_DEVICE: u32 = 0x1;
pub const LP_PARTITION_ATTR_READONLY: u32 = 1;
pub const LP_PARTITION_ATTR_SLOT_SUFFIXED: u32 = 2;
pub const LP_PARTITION_ATTR_UPDATED: u32 = 4;
pub const LP_PARTITION_ATTR_DISABLED: u32 = 8;
pub const LP_EXTENT_LINEAR: u32 = 0;
pub const LP_EXTENT_ZERO: u32 = 1;
pub const LP_GROUP_FLAG_SLOT_SUFFIXED: u32 = 1;
pub const LP_BLOCK_DEVICE_FLAG_SLOT_SUFFIXED: u32 = 1;
pub const SECTOR_SIZE: u64 = 512;

const GEOMETRY_STRUCT_SIZE: u32 = 52;
const HEADER_SIZE_V0: usize = 128;
const HEADER_SIZE_V2: usize = 256;
const PARTITION_ENTRY_SIZE: u32 = 52;
const EXTENT_ENTRY_SIZE: u32 = 24;
const GROUP_ENTRY_SIZE: u32 = 48;
const BLOCK_DEVICE_ENTRY_SIZE: u32 = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Geometry {
    pub metadata_max_size: u32,
    pub metadata_slot_count: u32,
    pub logical_block_size: u32,
}

impl Default for Geometry {
    fn default() -> Self {
        Self { metadata_max_size: 65536, metadata_slot_count: 2, logical_block_size: 4096 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Partition {
    pub name: String,
    pub attributes: u32,
    pub first_extent_index: u32,
    pub num_extents: u32,
    pub group_index: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Extent {
    pub num_sectors: u64,
    pub target_type: u32,
    pub target_data: u64,
    pub target_source: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Group {
    pub name: String,
    pub flags: u32,
    pub maximum_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BlockDevice {
    pub first_logical_sector: u64,
    pub alignment: u32,
    pub alignment_offset: u32,
    pub size: u64,
    pub partition_name: String,
    pub flags: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Metadata {
    pub geometry: Geometry,
    pub major: u16,
    pub minor: u16,
    pub header_flags: u32,
    pub partitions: Vec<Partition>,
    pub extents: Vec<Extent>,
    pub groups: Vec<Group>,
    pub block_devices: Vec<BlockDevice>,
}

impl Partition {
    pub fn size_bytes(&self, md: &Metadata) -> u64 {
        let mut total: u64 = 0;
        for i in self.first_extent_index..self.first_extent_index.saturating_add(self.num_extents) {
            if let Some(e) = md.extents.get(i as usize) {
                total = total.saturating_add(e.num_sectors.saturating_mul(SECTOR_SIZE));
            }
        }
        total
    }
}

fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data);
    let out = h.finalize();
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&out);
    arr
}

fn decode_name(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn encode_name(name: &str, out: &mut [u8]) -> Result<()> {
    if name.len() >= out.len() {
        return Err(DnaError::format(format!("name too long: {name}")));
    }
    out.fill(0);
    out[..name.len()].copy_from_slice(name.as_bytes());
    Ok(())
}

fn read_at<R: Read + Seek>(r: &mut R, offset: u64, buf: &mut [u8]) -> Result<()> {
    r.seek(SeekFrom::Start(offset))?;
    r.read_exact(buf)?;
    Ok(())
}

fn get_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}
fn get_u16(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}
fn get_u64(buf: &[u8], off: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&buf[off..off + 8]);
    u64::from_le_bytes(a)
}
fn put_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}
fn put_u16(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
}
fn put_u64(buf: &mut [u8], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

pub fn primary_slot_offset(geom: &Geometry, slot: u32) -> u64 {
    LP_PARTITION_RESERVED_BYTES + 2 * LP_METADATA_GEOMETRY_SIZE as u64
        + slot as u64 * geom.metadata_max_size as u64
}
pub fn backup_slot_offset(geom: &Geometry, slot: u32) -> u64 {
    primary_slot_offset(geom, 0)
        + geom.metadata_slot_count as u64 * geom.metadata_max_size as u64
        + slot as u64 * geom.metadata_max_size as u64
}

fn parse_geometry_bytes(buf: &[u8]) -> Result<Geometry> {
    if buf.len() < LP_METADATA_GEOMETRY_SIZE {
        return Err(DnaError::format("geometry too small"));
    }
    let magic = get_u32(buf, 0);
    if magic != LP_METADATA_GEOMETRY_MAGIC {
        return Err(DnaError::format(format!("bad geometry magic: {magic:#010x}")));
    }
    let struct_size = get_u32(buf, 4) as usize;
    if struct_size < 52 || struct_size > LP_METADATA_GEOMETRY_SIZE {
        return Err(DnaError::format(format!("bad geometry struct_size: {struct_size}")));
    }
    let mut tmp = buf[..struct_size].to_vec();
    let verify_len = 52usize.min(tmp.len());
    for b in &mut tmp[8..40] { *b = 0; }
    let expected = sha256(&tmp[..verify_len]);
    let stored = &buf[8..40];
    if expected.as_slice() != stored {
        return Err(DnaError::format("geometry checksum mismatch"));
    }
    Ok(Geometry {
        metadata_max_size: get_u32(buf, 40),
        metadata_slot_count: get_u32(buf, 44),
        logical_block_size: get_u32(buf, 48),
    })
}

pub fn read_geometry<R: Read + Seek>(r: &mut R) -> Result<Geometry> {
    let mut buf = vec![0u8; LP_METADATA_GEOMETRY_SIZE];
    let primary_off = LP_PARTITION_RESERVED_BYTES;
    let backup_off = LP_PARTITION_RESERVED_BYTES + LP_METADATA_GEOMETRY_SIZE as u64;
    if read_at(r, primary_off, &mut buf).is_ok() {
        if let Ok(g) = parse_geometry_bytes(&buf) {
            if g.metadata_max_size != 0 && g.metadata_slot_count != 0 {
                return Ok(g);
            }
        }
    }
    let mut buf2 = vec![0u8; LP_METADATA_GEOMETRY_SIZE];
    read_at(r, backup_off, &mut buf2)?;
    let g = parse_geometry_bytes(&buf2)?;
    if g.metadata_max_size == 0 || g.metadata_slot_count == 0 {
        return Err(DnaError::format("invalid geometry"));
    }
    Ok(g)
}

pub fn serialize_geometry(geom: &Geometry) -> Vec<u8> {
    let mut buf = vec![0u8; LP_METADATA_GEOMETRY_SIZE];
    put_u32(&mut buf, 0, LP_METADATA_GEOMETRY_MAGIC);
    put_u32(&mut buf, 4, GEOMETRY_STRUCT_SIZE);
    put_u32(&mut buf, 40, geom.metadata_max_size);
    put_u32(&mut buf, 44, geom.metadata_slot_count);
    put_u32(&mut buf, 48, geom.logical_block_size);
    let mut tmp = buf[..52].to_vec();
    for b in &mut tmp[8..40] { *b = 0; }
    let sum = sha256(&tmp);
    buf[8..40].copy_from_slice(&sum);
    buf
}

struct TableDesc { offset: u32, num_entries: u32, entry_size: u32 }

fn parse_slot<R: Read + Seek>(r: &mut R, offset: u64, geom: &Geometry) -> Result<Metadata> {
    let max = geom.metadata_max_size as usize;
    if max < HEADER_SIZE_V0 {
        return Err(DnaError::format("metadata_max_size too small"));
    }
    let mut hdr128 = vec![0u8; HEADER_SIZE_V0];
    read_at(r, offset, &mut hdr128)?;
    if get_u32(&hdr128, 0) != LP_METADATA_HEADER_MAGIC {
        return Err(DnaError::format("bad metadata header magic"));
    }
    let major = get_u16(&hdr128, 4);
    let minor = get_u16(&hdr128, 6);
    let header_size = get_u32(&hdr128, 8) as usize;
    if header_size < HEADER_SIZE_V0 || header_size > max {
        return Err(DnaError::format(format!("bad header_size: {header_size}")));
    }
    let mut header = vec![0u8; header_size];
    read_at(r, offset, &mut header)?;
    let stored_hdr = header[12..44].to_vec();
    for b in &mut header[12..44] { *b = 0; }
    if sha256(&header).as_slice() != stored_hdr.as_slice() {
        return Err(DnaError::format("header checksum mismatch"));
    }
    let tables_size = get_u32(&header, 44) as usize;
    let stored_tables = header[48..80].to_vec();
    if HEADER_SIZE_V0 + tables_size > max {
        return Err(DnaError::format("tables exceed metadata_max_size"));
    }
    let mut tables = vec![0u8; tables_size];
    if tables_size > 0 {
        read_at(r, offset + header_size as u64, &mut tables)?;
    }
    if sha256(&tables).as_slice() != stored_tables.as_slice() {
        return Err(DnaError::format("tables checksum mismatch"));
    }
    let mut descs = [TableDesc { offset: 0, num_entries: 0, entry_size: 0 },
                     TableDesc { offset: 0, num_entries: 0, entry_size: 0 },
                     TableDesc { offset: 0, num_entries: 0, entry_size: 0 },
                     TableDesc { offset: 0, num_entries: 0, entry_size: 0 }];
    for i in 0..4 {
        let off = 80 + i * 12;
        descs[i] = TableDesc {
            offset: get_u32(&header, off),
            num_entries: get_u32(&header, off + 4),
            entry_size: get_u32(&header, off + 8),
        };
    }
    let header_flags = if minor >= 2 && header_size >= 132 { get_u32(&header, 128) } else { 0 };

    let slice = |d: &TableDesc, min_size: u32, idx: u32| -> Result<&[u8]> {
        let es = if d.entry_size == 0 { min_size } else { d.entry_size };
        if es < min_size {
            return Err(DnaError::format("table entry_size too small"));
        }
        let start = d.offset as usize + idx as usize * es as usize;
        let end = start + min_size as usize;
        if end > tables.len() {
            return Err(DnaError::format("table entry out of bounds"));
        }
        Ok(&tables[start..end])
    };

    let mut partitions = Vec::new();
    for i in 0..descs[0].num_entries {
        let e = slice(&descs[0], PARTITION_ENTRY_SIZE, i)?;
        partitions.push(Partition {
            name: decode_name(&e[0..36]),
            attributes: get_u32(e, 36),
            first_extent_index: get_u32(e, 40),
            num_extents: get_u32(e, 44),
            group_index: get_u32(e, 48),
        });
    }
    let mut extents = Vec::new();
    for i in 0..descs[1].num_entries {
        let e = slice(&descs[1], EXTENT_ENTRY_SIZE, i)?;
        extents.push(Extent {
            num_sectors: get_u64(e, 0),
            target_type: get_u32(e, 8),
            target_data: get_u64(e, 12),
            target_source: get_u32(e, 20),
        });
    }
    let mut groups = Vec::new();
    for i in 0..descs[2].num_entries {
        let e = slice(&descs[2], GROUP_ENTRY_SIZE, i)?;
        groups.push(Group {
            name: decode_name(&e[0..36]),
            flags: get_u32(e, 36),
            maximum_size: get_u64(e, 40),
        });
    }
    let mut block_devices = Vec::new();
    for i in 0..descs[3].num_entries {
        let e = slice(&descs[3], BLOCK_DEVICE_ENTRY_SIZE, i)?;
        block_devices.push(BlockDevice {
            first_logical_sector: get_u64(e, 0),
            alignment: get_u32(e, 8),
            alignment_offset: get_u32(e, 12),
            size: get_u64(e, 16),
            partition_name: decode_name(&e[24..60]),
            flags: get_u32(e, 60),
        });
    }
    Ok(Metadata {
        geometry: geom.clone(),
        major,
        minor,
        header_flags,
        partitions,
        extents,
        groups,
        block_devices,
    })
}

pub fn read_metadata<R: Read + Seek>(r: &mut R, slot: u32) -> Result<Metadata> {
    let geom = read_geometry(r)?;
    if slot >= geom.metadata_slot_count && geom.metadata_slot_count != 0 {
        return Err(DnaError::format(format!("metadata slot out of range: {slot}")));
    }
    match parse_slot(r, primary_slot_offset(&geom, slot), &geom) {
        Ok(md) => Ok(md),
        Err(primary_err) => {
            match parse_slot(r, backup_slot_offset(&geom, slot), &geom) {
                Ok(md) => Ok(md),
                Err(_) => Err(primary_err),
            }
        }
    }
}

pub fn serialize_metadata(md: &Metadata) -> Result<Vec<u8>> {
    let mut tables: Vec<u8> = Vec::new();
    let p_offset = tables.len() as u32;
    for p in &md.partitions {
        let mut e = vec![0u8; PARTITION_ENTRY_SIZE as usize];
        encode_name(&p.name, &mut e[0..36])?;
        put_u32(&mut e, 36, p.attributes);
        put_u32(&mut e, 40, p.first_extent_index);
        put_u32(&mut e, 44, p.num_extents);
        put_u32(&mut e, 48, p.group_index);
        tables.extend_from_slice(&e);
    }
    let e_offset = tables.len() as u32;
    for ext in &md.extents {
        let mut e = vec![0u8; EXTENT_ENTRY_SIZE as usize];
        put_u64(&mut e, 0, ext.num_sectors);
        put_u32(&mut e, 8, ext.target_type);
        put_u64(&mut e, 12, ext.target_data);
        put_u32(&mut e, 20, ext.target_source);
        tables.extend_from_slice(&e);
    }
    let g_offset = tables.len() as u32;
    for g in &md.groups {
        let mut e = vec![0u8; GROUP_ENTRY_SIZE as usize];
        encode_name(&g.name, &mut e[0..36])?;
        put_u32(&mut e, 36, g.flags);
        put_u64(&mut e, 40, g.maximum_size);
        tables.extend_from_slice(&e);
    }
    let b_offset = tables.len() as u32;
    for b in &md.block_devices {
        let mut e = vec![0u8; BLOCK_DEVICE_ENTRY_SIZE as usize];
        put_u64(&mut e, 0, b.first_logical_sector);
        put_u32(&mut e, 8, b.alignment);
        put_u32(&mut e, 12, b.alignment_offset);
        put_u64(&mut e, 16, b.size);
        encode_name(&b.partition_name, &mut e[24..60])?;
        put_u32(&mut e, 60, b.flags);
        tables.extend_from_slice(&e);
    }

    let header_size: usize = if md.minor >= 2 { HEADER_SIZE_V2 } else { HEADER_SIZE_V0 };
    let total = header_size + tables.len();
    let max = md.geometry.metadata_max_size as usize;
    if max != 0 && total > max {
        return Err(DnaError::format("metadata exceeds metadata_max_size"));
    }
    let mut header = vec![0u8; header_size];
    put_u32(&mut header, 0, LP_METADATA_HEADER_MAGIC);
    put_u16(&mut header, 4, md.major);
    put_u16(&mut header, 6, md.minor);
    put_u32(&mut header, 8, header_size as u32);
    put_u32(&mut header, 44, tables.len() as u32);
    let tsum = sha256(&tables);
    header[48..80].copy_from_slice(&tsum);
    let descs: [(u32, u32, u32); 4] = [
        (p_offset, md.partitions.len() as u32, PARTITION_ENTRY_SIZE),
        (e_offset, md.extents.len() as u32, EXTENT_ENTRY_SIZE),
        (g_offset, md.groups.len() as u32, GROUP_ENTRY_SIZE),
        (b_offset, md.block_devices.len() as u32, BLOCK_DEVICE_ENTRY_SIZE),
    ];
    for (i, (off, num, sz)) in descs.iter().enumerate() {
        let o = 80 + i * 12;
        put_u32(&mut header, o, *off);
        put_u32(&mut header, o + 4, *num);
        put_u32(&mut header, o + 8, *sz);
    }
    if md.minor >= 2 {
        put_u32(&mut header, 128, md.header_flags);
    }
    let mut tmp = header.clone();
    for b in &mut tmp[12..44] { *b = 0; }
    let hsum = sha256(&tmp);
    header[12..44].copy_from_slice(&hsum);

    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&header);
    out.extend_from_slice(&tables);
    Ok(out)
}

/// Decode partition attribute bits into AOSP-style names.
pub fn partition_attributes_string(attrs: u32) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if attrs & LP_PARTITION_ATTR_READONLY != 0 {
        parts.push("readonly");
    }
    if attrs & LP_PARTITION_ATTR_SLOT_SUFFIXED != 0 {
        parts.push("slot-suffixed");
    }
    if attrs & LP_PARTITION_ATTR_UPDATED != 0 {
        parts.push("updated");
    }
    if attrs & LP_PARTITION_ATTR_DISABLED != 0 {
        parts.push("disabled");
    }
    if parts.is_empty() {
        "none".to_string()
    } else {
        parts.join(" ")
    }
}

pub fn group_flags_string(flags: u32) -> String {
    if flags & LP_GROUP_FLAG_SLOT_SUFFIXED != 0 {
        "slot-suffixed".to_string()
    } else {
        "none".to_string()
    }
}

pub fn block_device_flags_string(flags: u32) -> String {
    if flags & LP_BLOCK_DEVICE_FLAG_SLOT_SUFFIXED != 0 {
        "slot-suffixed".to_string()
    } else {
        "none".to_string()
    }
}

/// Format metadata like AOSP `lpdump` (geometry, partitions, groups,
/// block devices, Virtual AB flag). Slot is assumed already selected.
pub fn format_dump(md: &Metadata) -> String {
    let mut s = String::new();
    s.push_str(&format!("Slot 0:\n"));
    s.push_str(&format!("Metadata version: {}.{}\n", md.major, md.minor));
    s.push_str(&format!("Header flags: {}\n", md.header_flags));
    let vab = md.header_flags & LP_HEADER_FLAG_VIRTUAL_AB_DEVICE != 0;
    s.push_str(&format!(
        "Virtual AB device: {} (virtual-ab: {})\n",
        if vab { "true" } else { "false" },
        if vab { "true" } else { "false" }
    ));
    s.push_str("Geometry:\n");
    s.push_str(&format!("  Metadata max size: {}\n", md.geometry.metadata_max_size));
    s.push_str(&format!("  Metadata slot count: {}\n", md.geometry.metadata_slot_count));
    s.push_str(&format!("  Logical block size: {}\n", md.geometry.logical_block_size));
    s.push_str(&format!("Partitions:\n"));
    for (i, p) in md.partitions.iter().enumerate() {
        let group_name = md
            .groups
            .get(p.group_index as usize)
            .map(|g| g.name.as_str())
            .unwrap_or("");
        s.push_str(&format!("  {}:\n", p.name));
        s.push_str(&format!("    Name: {}\n", p.name));
        s.push_str(&format!("    Group: {}\n", group_name));
        s.push_str(&format!("    Group index: {}\n", p.group_index));
        s.push_str(&format!(
            "    Attributes: {} ({})\n",
            p.attributes,
            partition_attributes_string(p.attributes)
        ));
        s.push_str(&format!("    Size: {} bytes\n", p.size_bytes(md)));
        s.push_str(&format!("    First extent index: {}\n", p.first_extent_index));
        s.push_str(&format!("    Number of extents: {}\n", p.num_extents));
        s.push_str("    Extents:\n");
        for j in 0..p.num_extents {
            let idx = p.first_extent_index + j;
            if let Some(e) = md.extents.get(idx as usize) {
                let kind = if e.target_type == LP_EXTENT_LINEAR {
                    "linear"
                } else if e.target_type == LP_EXTENT_ZERO {
                    "zero"
                } else {
                    "unknown"
                };
                s.push_str(&format!(
                    "      {}: {} target_type={} start_sector={} target_data={} num_sectors={} target_source={} ({} bytes)\n",
                    idx,
                    kind,
                    e.target_type,
                    e.target_data,
                    e.target_data,
                    e.num_sectors,
                    e.target_source,
                    e.num_sectors.saturating_mul(SECTOR_SIZE)
                ));
            }
        }
        let _ = i;
    }
    s.push_str("Groups:\n");
    for g in &md.groups {
        s.push_str(&format!("  {}:\n", g.name));
        s.push_str(&format!("    Name: {}\n", g.name));
        s.push_str(&format!("    Flags: {} ({})\n", g.flags, group_flags_string(g.flags)));
        s.push_str(&format!("    Maximum size: {} bytes\n", g.maximum_size));
        s.push_str(&format!("    Max size: {}\n", g.maximum_size));
    }
    s.push_str("Block devices:\n");
    for b in &md.block_devices {
        s.push_str(&format!("  {}:\n", b.partition_name));
        s.push_str(&format!("    Partition name: {}\n", b.partition_name));
        s.push_str(&format!("    Size: {} bytes\n", b.size));
        s.push_str(&format!("    First logical sector: {}\n", b.first_logical_sector));
        s.push_str(&format!("    Alignment: {}\n", b.alignment));
        s.push_str(&format!("    Alignment offset: {}\n", b.alignment_offset));
        s.push_str(&format!("    Flags: {} ({})\n", b.flags, block_device_flags_string(b.flags)));
    }
    s
}

/// Read `slot` metadata from a seekable raw super image and format it.
pub fn dump_metadata<R: Read + Seek>(r: &mut R, slot: u32) -> Result<String> {
    let md = read_metadata(r, slot)?;
    Ok(format_dump(&md))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    fn sample() -> Metadata {
        let geom = Geometry { metadata_max_size: 65536, metadata_slot_count: 2, logical_block_size: 4096 };
        Metadata {
            geometry: geom,
            major: 10,
            minor: 0,
            header_flags: 0,
            partitions: vec![
                Partition { name: "system".into(), attributes: 1, first_extent_index: 0, num_extents: 1, group_index: 1 },
                Partition { name: "vendor".into(), attributes: 0, first_extent_index: 1, num_extents: 1, group_index: 1 },
            ],
            extents: vec![
                Extent { num_sectors: 6144, target_type: 0, target_data: 2048, target_source: 0 },
                Extent { num_sectors: 2048, target_type: 0, target_data: 8192, target_source: 0 },
            ],
            groups: vec![
                Group { name: "default".into(), flags: 0, maximum_size: 0 },
                Group { name: "main".into(), flags: 0, maximum_size: 12 * 1024 * 1024 },
            ],
            block_devices: vec![
                BlockDevice { first_logical_sector: 2048, alignment: 1048576, alignment_offset: 0, size: 16 * 1024 * 1024, partition_name: "super".into(), flags: 0 },
            ],
        }
    }

    fn write_image(path: &std::path::Path, md: &Metadata) {
        let geom_bytes = serialize_geometry(&md.geometry);
        let ser = serialize_metadata(md).unwrap();
        let max = md.geometry.metadata_max_size as usize;
        let slots = md.geometry.metadata_slot_count as usize;
        let mut f = std::fs::File::create(path).unwrap();
        f.write_all(&vec![0u8; 4096]).unwrap();
        f.write_all(&geom_bytes).unwrap();
        f.write_all(&geom_bytes).unwrap();
        for _ in 0..slots {
            f.write_all(&ser).unwrap();
            f.write_all(&vec![0u8; max - ser.len()]).unwrap();
        }
        for _ in 0..slots {
            f.write_all(&ser).unwrap();
            f.write_all(&vec![0u8; max - ser.len()]).unwrap();
        }
    }

    #[test]
    fn round_trip_and_backup_fallback() {
        let md = sample();
        let ser = serialize_metadata(&md).unwrap();
        assert!(ser.len() <= 65536);
        let mut buf = vec![0u8; 4096];
        buf.extend_from_slice(&serialize_geometry(&md.geometry));
        buf.extend_from_slice(&serialize_geometry(&md.geometry));
        buf.extend_from_slice(&ser);
        buf.resize(4096 + 8192 + 65536, 0);
        buf.extend_from_slice(&ser);
        buf.resize(4096 + 8192 + 2 * 65536 + 65536, 0);
        let mut cur = Cursor::new(buf.clone());
        let parsed = read_metadata(&mut cur, 0).unwrap();
        assert_eq!(parsed.partitions.len(), 2);
        assert_eq!(parsed.groups.len(), 2);
        assert_eq!(parsed.partitions[0].name, "system");
        assert_eq!(parsed.partitions[0].size_bytes(&parsed), 6144 * 512);
        assert_eq!(parsed.extents[1].target_data, 8192);
        assert_eq!(parsed.block_devices[0].partition_name, "super");

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("super.img");
        write_image(&path, &md);
        {
            use std::io::{Seek, SeekFrom, Write as _};
            let mut f = std::fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
            f.seek(SeekFrom::Start(4096 + 8192 + 10)).unwrap();
            f.write_all(&[0xFF]).unwrap();
        }
        let mut f = std::fs::File::open(&path).unwrap();
        let parsed2 = read_metadata(&mut f, 0).unwrap();
        assert_eq!(parsed2.partitions.len(), 2);
        assert_eq!(parsed2.partitions[1].name, "vendor");
    }

    #[test]
    fn lpmake_built_super_dump_fields() {
        // Build a super image the same way lpmake serializes it
        // (geometry + slot metadata via serialize_*), then check
        // that format_dump / dump_metadata expose the key fields.
        let mut md = sample();
        md.minor = 2;
        md.header_flags = LP_HEADER_FLAG_VIRTUAL_AB_DEVICE;
        md.geometry.metadata_slot_count = 3;
        md.partitions[0].attributes =
            LP_PARTITION_ATTR_READONLY | LP_PARTITION_ATTR_SLOT_SUFFIXED;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("super.img");
        write_image(&path, &md);
        let mut f = std::fs::File::open(&path).unwrap();
        let text = dump_metadata(&mut f, 0).unwrap();
        assert!(text.contains("system"), "dump missing partition: {text}");
        assert!(text.contains("vendor"));
        assert!(text.contains("main"));
        assert!(text.contains("super"));
        assert!(text.contains("readonly"));
        assert!(text.contains("Virtual AB"));
        assert!(text.contains("Metadata max size: 65536"));
        assert!(text.contains("Metadata slot count: 3"));
        assert!(text.contains("Logical block size: 4096"));
        assert!(text.contains("Maximum size: 12582912"));
    }
}
