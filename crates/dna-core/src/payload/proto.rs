use crate::{DnaError, Result};

pub const REPLACE: u32 = 0;
pub const REPLACE_BZ: u32 = 1;
pub const MOVE: u32 = 2;
pub const BSDIFF: u32 = 3;
pub const SOURCE_COPY: u32 = 4;
pub const SOURCE_BSDIFF: u32 = 5;
pub const ZERO: u32 = 6;
pub const DISCARD: u32 = 7;
pub const REPLACE_XZ: u32 = 8;
pub const PUFFDIFF: u32 = 9;
pub const BROTLI_BSDIFF: u32 = 10;
pub const ZUCCHINI: u32 = 11;
pub const LZ4DIFF_BSDIFF: u32 = 12;
pub const LZ4DIFF_PUFFDIFF: u32 = 13;
pub const REPLACE_ZSTD: u32 = 14;

pub fn op_name(t: u32) -> &'static str {
    match t {
        REPLACE => "REPLACE",
        REPLACE_BZ => "REPLACE_BZ",
        MOVE => "MOVE",
        BSDIFF => "BSDIFF",
        SOURCE_COPY => "SOURCE_COPY",
        SOURCE_BSDIFF => "SOURCE_BSDIFF",
        ZERO => "ZERO",
        DISCARD => "DISCARD",
        REPLACE_XZ => "REPLACE_XZ",
        PUFFDIFF => "PUFFDIFF",
        BROTLI_BSDIFF => "BROTLI_BSDIFF",
        ZUCCHINI => "ZUCCHINI",
        LZ4DIFF_BSDIFF => "LZ4DIFF_BSDIFF",
        LZ4DIFF_PUFFDIFF => "LZ4DIFF_PUFFDIFF",
        REPLACE_ZSTD => "REPLACE_ZSTD",
        _ => "UNKNOWN",
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Extent {
    pub start_block: u64,
    pub num_blocks: u64,
}
impl Extent {
    pub const SPARSE_HOLE: u64 = u64::MAX;
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct InstallOperation {
    pub op_type: u32,
    pub data_offset: u64,
    pub data_length: u64,
    pub src_extents: Vec<Extent>,
    pub src_length: u64,
    pub dst_extents: Vec<Extent>,
    pub dst_length: u64,
    pub data_sha256_hash: Vec<u8>,
    pub src_sha256_hash: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PartitionInfo {
    pub size: u64,
    pub hash: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PartitionUpdate {
    pub partition_name: String,
    pub old_partition_info: Option<PartitionInfo>,
    pub new_partition_info: Option<PartitionInfo>,
    pub operations: Vec<InstallOperation>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DynamicPartitionGroup {
    pub name: String,
    pub size: u64,
    pub partition_names: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DynamicPartitionMetadata {
    pub groups: Vec<DynamicPartitionGroup>,
    pub snapshot_enabled: bool,
    pub vabc_enabled: bool,
    pub vabc_compression_param: String,
    pub cow_version: u32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Manifest {
    pub block_size: u32,
    pub minor_version: u32,
    pub partitions: Vec<PartitionUpdate>,
    pub max_timestamp: i64,
    pub dynamic_partition_metadata: Option<DynamicPartitionMetadata>,
    pub partial_update: bool,
    pub security_patch_level: String,
}

fn fmt_err(off: usize, msg: &str) -> DnaError {
    DnaError::format(format!("{msg} at offset {off}"))
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}
impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self { Self { buf, pos: 0 } }
    fn eof(&self) -> bool { self.pos >= self.buf.len() }
    fn read_varint(&mut self) -> Result<u64> {
        let start = self.pos;
        let mut v: u64 = 0;
        let mut shift = 0u32;
        loop {
            if self.pos >= self.buf.len() { return Err(fmt_err(start, "truncated varint")); }
            let b = self.buf[self.pos];
            self.pos += 1;
            if shift >= 64 { return Err(fmt_err(start, "varint too long")); }
            v |= ((b & 0x7f) as u64) << shift;
            if b & 0x80 == 0 { break; }
            shift += 7;
            if shift >= 70 { return Err(fmt_err(start, "varint too long")); }
        }
        Ok(v)
    }
    fn read_tag(&mut self) -> Result<(u32, u32)> {
        let start = self.pos;
        let v = self.read_varint()?;
        let field = (v >> 3) as u32;
        let wire = (v & 7) as u32;
        if field == 0 { return Err(fmt_err(start, "invalid field number 0")); }
        match wire {
            0 | 1 | 2 | 5 => Ok((field, wire)),
            _ => Err(fmt_err(start, &format!("unsupported wire type {wire}"))),
        }
    }
    fn read_len_slice(&mut self) -> Result<&'a [u8]> {
        let start = self.pos;
        let len = self.read_varint()? as usize;
        if len > self.buf.len() - self.pos { return Err(fmt_err(start, "truncated length-delimited field")); }
        let s = &self.buf[self.pos..self.pos + len];
        self.pos += len;
        Ok(s)
    }
    fn read_string(&mut self) -> Result<String> {
        let start = self.pos;
        let b = self.read_len_slice()?;
        String::from_utf8(b.to_vec()).map_err(|_| fmt_err(start, "invalid utf-8"))
    }
    fn read_bytes(&mut self) -> Result<Vec<u8>> { Ok(self.read_len_slice()?.to_vec()) }
    fn skip(&mut self, wire: u32) -> Result<()> {
        let start = self.pos;
        match wire {
            0 => { self.read_varint()?; }
            1 => { if self.buf.len() - self.pos < 8 { return Err(fmt_err(start, "truncated fixed64")); } self.pos += 8; }
            2 => { self.read_len_slice()?; }
            5 => { if self.buf.len() - self.pos < 4 { return Err(fmt_err(start, "truncated fixed32")); } self.pos += 4; }
            _ => return Err(fmt_err(start, &format!("unsupported wire type {wire}"))),
        }
        Ok(())
    }
    // Scalar value: plain varint, or packed (wire 2) taking last element.
    fn read_scalar(&mut self, wire: u32) -> Result<Option<u64>> {
        match wire {
            0 => Ok(Some(self.read_varint()?)),
            2 => {
                let start = self.pos;
                let vals = packed_varints(self.read_len_slice()?, start)?;
                Ok(vals.last().copied())
            }
            _ => Err(fmt_err(self.pos, "unexpected wire type for scalar field")),
        }
    }
}

pub fn packed_varints(buf: &[u8], base: usize) -> Result<Vec<u64>> {
    let mut r = Reader::new(buf);
    let mut out = Vec::new();
    while !r.eof() {
        let off = base + r.pos;
        out.push(r.read_varint().map_err(|_| fmt_err(off, "truncated varint in packed field"))?);
    }
    Ok(out)
}

fn parse_extent(buf: &[u8]) -> Result<Extent> {
    let mut r = Reader::new(buf);
    let mut e = Extent::default();
    while !r.eof() {
        let (f, w) = r.read_tag()?;
        match (f, w) {
            (1, 0 | 2) => if let Some(v) = r.read_scalar(w)? { e.start_block = v; },
            (2, 0 | 2) => if let Some(v) = r.read_scalar(w)? { e.num_blocks = v; },
            _ => r.skip(w)?,
        }
    }
    Ok(e)
}

fn parse_operation(buf: &[u8]) -> Result<InstallOperation> {
    let mut r = Reader::new(buf);
    let mut o = InstallOperation::default();
    while !r.eof() {
        let (f, w) = r.read_tag()?;
        match (f, w) {
            (1, 0 | 2) => if let Some(v) = r.read_scalar(w)? { o.op_type = v as u32; },
            (2, 0 | 2) => if let Some(v) = r.read_scalar(w)? { o.data_offset = v; },
            (3, 0 | 2) => if let Some(v) = r.read_scalar(w)? { o.data_length = v; },
            (4, 2) => o.src_extents.push(parse_extent(r.read_len_slice()?)?),
            (5, 0 | 2) => if let Some(v) = r.read_scalar(w)? { o.src_length = v; },
            (6, 2) => o.dst_extents.push(parse_extent(r.read_len_slice()?)?),
            (7, 0 | 2) => if let Some(v) = r.read_scalar(w)? { o.dst_length = v; },
            (8, 2) => o.data_sha256_hash = r.read_bytes()?,
            (9, 2) => o.src_sha256_hash = r.read_bytes()?,
            _ => r.skip(w)?,
        }
    }
    Ok(o)
}

fn parse_partition_info(buf: &[u8]) -> Result<PartitionInfo> {
    let mut r = Reader::new(buf);
    let mut p = PartitionInfo::default();
    while !r.eof() {
        let (f, w) = r.read_tag()?;
        match (f, w) {
            (1, 0 | 2) => if let Some(v) = r.read_scalar(w)? { p.size = v; },
            (2, 2) => p.hash = r.read_bytes()?,
            _ => r.skip(w)?,
        }
    }
    Ok(p)
}

fn parse_partition_update(buf: &[u8]) -> Result<PartitionUpdate> {
    let mut r = Reader::new(buf);
    let mut p = PartitionUpdate::default();
    while !r.eof() {
        let (f, w) = r.read_tag()?;
        match (f, w) {
            (1, 2) => p.partition_name = r.read_string()?,
            (6, 2) => p.old_partition_info = Some(parse_partition_info(r.read_len_slice()?)?),
            (7, 2) => p.new_partition_info = Some(parse_partition_info(r.read_len_slice()?)?),
            (8, 2) => p.operations.push(parse_operation(r.read_len_slice()?)?),
            _ => r.skip(w)?,
        }
    }
    Ok(p)
}

fn parse_group(buf: &[u8]) -> Result<DynamicPartitionGroup> {
    let mut r = Reader::new(buf);
    let mut g = DynamicPartitionGroup::default();
    while !r.eof() {
        let (f, w) = r.read_tag()?;
        match (f, w) {
            (1, 2) => g.name = r.read_string()?,
            (2, 0 | 2) => if let Some(v) = r.read_scalar(w)? { g.size = v; },
            (3, 2) => g.partition_names.push(r.read_string()?),
            _ => r.skip(w)?,
        }
    }
    Ok(g)
}

fn parse_dynamic(buf: &[u8]) -> Result<DynamicPartitionMetadata> {
    let mut r = Reader::new(buf);
    let mut d = DynamicPartitionMetadata::default();
    while !r.eof() {
        let (f, w) = r.read_tag()?;
        match (f, w) {
            (1, 2) => d.groups.push(parse_group(r.read_len_slice()?)?),
            (2, 0 | 2) => if let Some(v) = r.read_scalar(w)? { d.snapshot_enabled = v != 0; },
            (3, 0 | 2) => if let Some(v) = r.read_scalar(w)? { d.vabc_enabled = v != 0; },
            (4, 2) => d.vabc_compression_param = r.read_string()?,
            (5, 0 | 2) => if let Some(v) = r.read_scalar(w)? { d.cow_version = v as u32; },
            _ => r.skip(w)?,
        }
    }
    Ok(d)
}

pub fn parse_manifest(buf: &[u8]) -> Result<Manifest> {
    let mut r = Reader::new(buf);
    let mut m = Manifest { block_size: 4096, ..Default::default() };
    while !r.eof() {
        let (f, w) = r.read_tag()?;
        match (f, w) {
            (3, 0 | 2) => if let Some(v) = r.read_scalar(w)? { m.block_size = v as u32; },
            (12, 0 | 2) => if let Some(v) = r.read_scalar(w)? { m.minor_version = v as u32; },
            (13, 2) => m.partitions.push(parse_partition_update(r.read_len_slice()?)?),
            (14, 0 | 2) => if let Some(v) = r.read_scalar(w)? { m.max_timestamp = v as i64; },
            (15, 2) => m.dynamic_partition_metadata = Some(parse_dynamic(r.read_len_slice()?)?),
            (16, 0 | 2) => if let Some(v) = r.read_scalar(w)? { m.partial_update = v != 0; },
            (18, 2) => m.security_patch_level = r.read_string()?,
            _ => r.skip(w)?,
        }
    }
    Ok(m)
}

pub mod encode {
    use super::*;

    pub fn varint(out: &mut Vec<u8>, v: u64) {
        let mut v = v;
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 { out.push(b); break; }
            out.push(b | 0x80);
        }
    }
    fn tag(out: &mut Vec<u8>, field: u32, wire: u32) { varint(out, ((field as u64) << 3) | wire as u64); }
    fn var_field(out: &mut Vec<u8>, field: u32, v: u64) { tag(out, field, 0); varint(out, v); }
    fn bytes_field(out: &mut Vec<u8>, field: u32, b: &[u8]) { tag(out, field, 2); varint(out, b.len() as u64); out.extend_from_slice(b); }
    fn str_field(out: &mut Vec<u8>, field: u32, s: &str) { bytes_field(out, field, s.as_bytes()); }
    fn msg_field(out: &mut Vec<u8>, field: u32, b: &[u8]) { bytes_field(out, field, b); }

    fn enc_extent(e: &Extent) -> Vec<u8> {
        let mut o = Vec::new();
        if e.start_block != 0 { var_field(&mut o, 1, e.start_block); }
        if e.num_blocks != 0 { var_field(&mut o, 2, e.num_blocks); }
        o
    }
    fn enc_op(op: &InstallOperation) -> Vec<u8> {
        let mut o = Vec::new();
        if op.op_type != 0 { var_field(&mut o, 1, op.op_type as u64); }
        if op.data_offset != 0 { var_field(&mut o, 2, op.data_offset); }
        if op.data_length != 0 { var_field(&mut o, 3, op.data_length); }
        for e in &op.src_extents { msg_field(&mut o, 4, &enc_extent(e)); }
        if op.src_length != 0 { var_field(&mut o, 5, op.src_length); }
        for e in &op.dst_extents { msg_field(&mut o, 6, &enc_extent(e)); }
        if op.dst_length != 0 { var_field(&mut o, 7, op.dst_length); }
        if !op.data_sha256_hash.is_empty() { bytes_field(&mut o, 8, &op.data_sha256_hash); }
        if !op.src_sha256_hash.is_empty() { bytes_field(&mut o, 9, &op.src_sha256_hash); }
        o
    }
    fn enc_info(p: &PartitionInfo) -> Vec<u8> {
        let mut o = Vec::new();
        if p.size != 0 { var_field(&mut o, 1, p.size); }
        if !p.hash.is_empty() { bytes_field(&mut o, 2, &p.hash); }
        o
    }
    fn enc_partition(p: &PartitionUpdate) -> Vec<u8> {
        let mut o = Vec::new();
        if !p.partition_name.is_empty() { str_field(&mut o, 1, &p.partition_name); }
        if let Some(i) = &p.old_partition_info { msg_field(&mut o, 6, &enc_info(i)); }
        if let Some(i) = &p.new_partition_info { msg_field(&mut o, 7, &enc_info(i)); }
        for op in &p.operations { msg_field(&mut o, 8, &enc_op(op)); }
        o
    }
    fn enc_group(g: &DynamicPartitionGroup) -> Vec<u8> {
        let mut o = Vec::new();
        if !g.name.is_empty() { str_field(&mut o, 1, &g.name); }
        if g.size != 0 { var_field(&mut o, 2, g.size); }
        for n in &g.partition_names { str_field(&mut o, 3, n); }
        o
    }
    fn enc_dynamic(d: &DynamicPartitionMetadata) -> Vec<u8> {
        let mut o = Vec::new();
        for g in &d.groups { msg_field(&mut o, 1, &enc_group(g)); }
        if d.snapshot_enabled { var_field(&mut o, 2, 1); }
        if d.vabc_enabled { var_field(&mut o, 3, 1); }
        if !d.vabc_compression_param.is_empty() { str_field(&mut o, 4, &d.vabc_compression_param); }
        if d.cow_version != 0 { var_field(&mut o, 5, d.cow_version as u64); }
        o
    }

    pub fn encode_manifest(m: &Manifest) -> Vec<u8> {
        let mut o = Vec::new();
        var_field(&mut o, 3, m.block_size as u64); // always written
        if m.minor_version != 0 { var_field(&mut o, 12, m.minor_version as u64); }
        for p in &m.partitions { msg_field(&mut o, 13, &enc_partition(p)); }
        if m.max_timestamp != 0 { var_field(&mut o, 14, m.max_timestamp as u64); }
        if let Some(d) = &m.dynamic_partition_metadata { msg_field(&mut o, 15, &enc_dynamic(d)); }
        if m.partial_update { var_field(&mut o, 16, 1); }
        if !m.security_patch_level.is_empty() { str_field(&mut o, 18, &m.security_patch_level); }
        o
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Manifest {
        Manifest {
            block_size: 4096,
            minor_version: 2,
            partitions: vec![
                PartitionUpdate {
                    partition_name: "boot".into(),
                    old_partition_info: Some(PartitionInfo { size: 8192, hash: vec![1, 2, 3] }),
                    new_partition_info: Some(PartitionInfo { size: 16384, hash: vec![4, 5, 6] }),
                    operations: vec![InstallOperation {
                        op_type: REPLACE,
                        data_offset: 10,
                        data_length: 100,
                        src_extents: vec![],
                        src_length: 0,
                        dst_extents: vec![Extent { start_block: 0, num_blocks: 4 }, Extent { start_block: Extent::SPARSE_HOLE, num_blocks: 2 }],
                        dst_length: 16384,
                        data_sha256_hash: vec![0xAA; 32],
                        src_sha256_hash: vec![],
                    }],
                },
                PartitionUpdate {
                    partition_name: "system".into(),
                    old_partition_info: None,
                    new_partition_info: Some(PartitionInfo { size: 4096, hash: vec![9] }),
                    operations: vec![InstallOperation {
                        op_type: SOURCE_COPY,
                        src_extents: vec![Extent { start_block: 8, num_blocks: 1 }],
                        src_length: 4096,
                        dst_extents: vec![Extent { start_block: 0, num_blocks: 1 }],
                        dst_length: 4096,
                        src_sha256_hash: vec![0xBB; 32],
                        ..Default::default()
                    }],
                },
            ],
            max_timestamp: 123456789,
            dynamic_partition_metadata: Some(DynamicPartitionMetadata {
                groups: vec![DynamicPartitionGroup { name: "default".into(), size: 1048576, partition_names: vec!["system".into(), "vendor".into()] }],
                snapshot_enabled: true,
                vabc_enabled: true,
                vabc_compression_param: "lz4".into(),
                cow_version: 2,
            }),
            partial_update: true,
            security_patch_level: "2024-01-01".into(),
        }
    }

    #[test]
    fn round_trip() {
        let m = sample();
        let buf = encode::encode_manifest(&m);
        assert_eq!(parse_manifest(&buf).unwrap(), m);
    }

    #[test]
    fn unknown_fields_skipped() {
        let m = sample();
        let mut buf = encode::encode_manifest(&m);
        // field 100 varint, 101 fixed64, 102 fixed32, 103 nested message
        encode::varint(&mut buf, (100u64 << 3) | 0); encode::varint(&mut buf, 12345);
        encode::varint(&mut buf, (101u64 << 3) | 1); buf.extend_from_slice(&[1u8; 8]);
        encode::varint(&mut buf, (102u64 << 3) | 5); buf.extend_from_slice(&[2u8; 4]);
        encode::varint(&mut buf, (103u64 << 3) | 2); encode::varint(&mut buf, 3); buf.extend_from_slice(&[3u8; 3]);
        assert_eq!(parse_manifest(&buf).unwrap(), m);
    }

    #[test]
    fn truncated_varint_errors() {
        let e = parse_manifest(&[0x18, 0x80]).unwrap_err().to_string();
        assert!(e.contains("offset"), "{e}");
        assert!(parse_manifest(&[0x1b]).is_err()); // wire type 3 rejected
    }

    #[test]
    fn default_block_size() {
        // only field 12 (minor_version) = 1
        let m = parse_manifest(&[0x60, 0x01]).unwrap();
        assert_eq!(m.block_size, 4096);
        assert_eq!(m.minor_version, 1);
    }

    #[test]
    fn op_names() {
        assert_eq!(op_name(REPLACE), "REPLACE");
        assert_eq!(op_name(REPLACE_ZSTD), "REPLACE_ZSTD");
        assert_eq!(op_name(999), "UNKNOWN");
    }
}
