use crate::{DnaError, Result};
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub const SPARSE_MAGIC: u32 = 0xED26_FF3A;
pub const CHUNK_TYPE_RAW: u16 = 0xCAC1;
pub const CHUNK_TYPE_FILL: u16 = 0xCAC2;
pub const CHUNK_TYPE_DONT_CARE: u16 = 0xCAC3;
pub const CHUNK_TYPE_CRC32: u16 = 0xCAC4;

const FILE_HDR_SZ: u16 = 28;
const CHUNK_HDR_SZ: u16 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SparseHeader {
    pub blk_sz: u32,
    pub total_blks: u32,
    pub total_chunks: u32,
    pub file_hdr_sz: u16,
    pub chunk_hdr_sz: u16,
}

fn skip_exact<R: Read>(r: &mut R, mut n: u64) -> Result<()> {
    let mut buf = [0u8; 8192];
    while n > 0 {
        let take = std::cmp::min(n, buf.len() as u64) as usize;
        r.read_exact(&mut buf[..take])?;
        n -= take as u64;
    }
    Ok(())
}

pub fn read_header<R: Read>(r: &mut R) -> Result<SparseHeader> {
    let mut hdr = [0u8; 28];
    r.read_exact(&mut hdr)?;
    let magic = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
    if magic != SPARSE_MAGIC {
        return Err(DnaError::format(format!(
            "bad sparse magic: 0x{magic:08X}"
        )));
    }
    let major_version = u16::from_le_bytes(hdr[4..6].try_into().unwrap());
    // minor_version at hdr[6..8] is ignored on read.
    if major_version != 1 {
        return Err(DnaError::unsupported(format!(
            "unsupported sparse major version: {major_version}"
        )));
    }
    let file_hdr_sz = u16::from_le_bytes(hdr[8..10].try_into().unwrap());
    let chunk_hdr_sz = u16::from_le_bytes(hdr[10..12].try_into().unwrap());
    let blk_sz = u32::from_le_bytes(hdr[12..16].try_into().unwrap());
    let total_blks = u32::from_le_bytes(hdr[16..20].try_into().unwrap());
    let total_chunks = u32::from_le_bytes(hdr[20..24].try_into().unwrap());
    // image_checksum at hdr[24..28] is ignored on read.

    if file_hdr_sz < FILE_HDR_SZ {
        return Err(DnaError::format(format!(
            "invalid file_hdr_sz: {file_hdr_sz}"
        )));
    }
    if chunk_hdr_sz < CHUNK_HDR_SZ {
        return Err(DnaError::format(format!(
            "invalid chunk_hdr_sz: {chunk_hdr_sz}"
        )));
    }
    if blk_sz == 0 || blk_sz % 4 != 0 {
        return Err(DnaError::format(format!("invalid blk_sz: {blk_sz}")));
    }
    if file_hdr_sz > FILE_HDR_SZ {
        skip_exact(r, (file_hdr_sz - FILE_HDR_SZ) as u64)?;
    }
    Ok(SparseHeader {
        blk_sz,
        total_blks,
        total_chunks,
        file_hdr_sz,
        chunk_hdr_sz,
    })
}

pub fn is_sparse(path: &Path) -> bool {
    match File::open(path) {
        Ok(mut f) => read_header(&mut f).is_ok(),
        Err(_) => false,
    }
}

pub fn unsparse_to<R: Read, W: Write + Seek>(mut r: R, w: &mut W) -> Result<u64> {
    let hdr = read_header(&mut r)?;
    let blk_sz = hdr.blk_sz as u64;
    let chunk_hdr_sz = hdr.chunk_hdr_sz as u64;

    w.seek(SeekFrom::Start(0))?;

    let mut sum_chunk_blks: u64 = 0;
    let mut pos: u64 = 0;
    let mut buf = vec![0u8; 1 << 20];

    for _ in 0..hdr.total_chunks {
        let mut ch = [0u8; 12];
        r.read_exact(&mut ch)?;
        let chunk_type = u16::from_le_bytes(ch[0..2].try_into().unwrap());
        let chunk_sz = u32::from_le_bytes(ch[4..8].try_into().unwrap()) as u64;
        let total_sz = u32::from_le_bytes(ch[8..12].try_into().unwrap()) as u64;

        if hdr.chunk_hdr_sz > CHUNK_HDR_SZ {
            skip_exact(&mut r, (hdr.chunk_hdr_sz - CHUNK_HDR_SZ) as u64)?;
        }

        let data_len = chunk_sz.checked_mul(blk_sz).ok_or_else(|| {
            DnaError::format("sparse chunk size overflow")
        })?;

        match chunk_type {
            CHUNK_TYPE_RAW => {
                let expected = chunk_hdr_sz.checked_add(data_len).ok_or_else(|| {
                    DnaError::format("sparse chunk size overflow")
                })?;
                if total_sz != expected {
                    return Err(DnaError::format(format!(
                        "invalid RAW chunk total_sz: {total_sz} (expected {expected})"
                    )));
                }
                let mut remaining = data_len;
                while remaining > 0 {
                    let n = std::cmp::min(remaining, buf.len() as u64) as usize;
                    r.read_exact(&mut buf[..n])?;
                    w.write_all(&buf[..n])?;
                    remaining -= n as u64;
                }
            }
            CHUNK_TYPE_FILL => {
                let expected = chunk_hdr_sz + 4;
                if total_sz != expected {
                    return Err(DnaError::format(format!(
                        "invalid FILL chunk total_sz: {total_sz} (expected {expected})"
                    )));
                }
                let mut pat = [0u8; 4];
                r.read_exact(&mut pat)?;
                for i in (0..buf.len()).step_by(4) {
                    buf[i..i + 4].copy_from_slice(&pat);
                }
                let mut remaining = data_len;
                while remaining > 0 {
                    let n = std::cmp::min(remaining, buf.len() as u64) as usize;
                    w.write_all(&buf[..n])?;
                    remaining -= n as u64;
                }
            }
            CHUNK_TYPE_DONT_CARE => {
                if total_sz != chunk_hdr_sz {
                    return Err(DnaError::format(format!(
                        "invalid DONT_CARE chunk total_sz: {total_sz} (expected {chunk_hdr_sz})"
                    )));
                }
                if data_len > 0 {
                    let delta = i64::try_from(data_len).map_err(|_| {
                        DnaError::format("DONT_CARE chunk too large")
                    })?;
                    w.seek(SeekFrom::Current(delta))?;
                }
            }
            CHUNK_TYPE_CRC32 => {
                let expected = chunk_hdr_sz + 4;
                if total_sz != expected {
                    return Err(DnaError::format(format!(
                        "invalid CRC32 chunk total_sz: {total_sz} (expected {expected})"
                    )));
                }
                let mut crc = [0u8; 4];
                r.read_exact(&mut crc)?;
                // CRC32 chunks carry no blocks in well-formed images.
            }
            other => {
                return Err(DnaError::unsupported(format!(
                    "unsupported sparse chunk type: 0x{other:04X}"
                )));
            }
        }

        sum_chunk_blks += chunk_sz;
        if chunk_type != CHUNK_TYPE_CRC32 {
            pos += data_len;
        }
    }

    if sum_chunk_blks != hdr.total_blks as u64 {
        return Err(DnaError::format(format!(
            "sparse chunk block sum {sum_chunk_blks} != total_blks {}",
            hdr.total_blks
        )));
    }

    let total_bytes = hdr.total_blks as u64 * blk_sz;
    if pos < total_bytes {
        // Extend generically (e.g. Cursor or File) when trailing region is a hole.
        w.seek(SeekFrom::Start(total_bytes - 1))?;
        w.write_all(&[0])?;
    }
    w.seek(SeekFrom::Start(total_bytes))?;
    Ok(total_bytes)
}

pub fn simg2img_file(input: &Path, out: &mut File) -> Result<()> {
    let f = File::open(input)?;
    let len = unsparse_to(f, out)?;
    out.set_len(len)?;
    Ok(())
}

pub fn simg2img(inputs: &[PathBuf], out: &Path) -> Result<()> {
    if inputs.is_empty() {
        return Err(DnaError::invalid("simg2img: no input files"));
    }
    // First pass: max output length.
    let mut max_len: u64 = 0;
    for p in inputs {
        let mut f = File::open(p)?;
        let hdr = read_header(&mut f)?;
        let len = hdr.total_blks as u64 * hdr.blk_sz as u64;
        if len > max_len {
            max_len = len;
        }
    }
    let mut out_file = File::create(out)?;
    for p in inputs {
        let f = File::open(p)?;
        unsparse_to(f, &mut out_file)?;
    }
    out_file.set_len(max_len)?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Chunk {
    Raw { start_blk: u64, count: u64 },
    Fill { pattern: u32, count: u64 },
    DontCare { count: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Raw,
    Fill(u32),
    DontCare,
}

pub fn img2simg(input: &Path, out: &Path, block_size: u32, hole_mode: bool) -> Result<()> {
    if block_size == 0 || block_size % 4 != 0 {
        return Err(DnaError::invalid("Invalid block size"));
    }
    let blk = block_size as u64;
    let max_raw = std::cmp::max(1u64, (u32::MAX as u64 - CHUNK_HDR_SZ as u64) / blk);
    let max_count = u32::MAX as u64;

    let file_len = std::fs::metadata(input)?.len();
    let total_blks_u64 = if file_len == 0 {
        0
    } else {
        file_len.div_ceil(blk)
    };
    let total_blks = u32::try_from(total_blks_u64)
        .map_err(|_| DnaError::format("image too large for sparse format"))?;

    // First pass: build chunk list.
    let mut chunks: Vec<Chunk> = Vec::new();
    {
        let mut f = File::open(input)?;
        let mut buf = vec![0u8; block_size as usize];
        let mut blk_idx: u64 = 0;
        loop {
            for b in buf.iter_mut() {
                *b = 0;
            }
            let mut filled: usize = 0;
            while filled < buf.len() {
                match f.read(&mut buf[filled..]) {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e.into()),
                }
            }
            if filled == 0 {
                break;
            }
            let first = &buf[0..4];
            let pattern = u32::from_le_bytes(first.try_into().unwrap());
            let is_fill = buf
                .chunks_exact(4)
                .all(|c| c == first);
            let is_zero = pattern == 0 && is_fill;
            let kind = if hole_mode && is_zero {
                BlockKind::DontCare
            } else if is_fill {
                BlockKind::Fill(pattern)
            } else {
                BlockKind::Raw
            };
            match kind {
                BlockKind::Raw => {
                    let merged = matches!(chunks.last_mut(), Some(Chunk::Raw { count, .. }) if *count < max_raw);
                    if merged {
                        if let Some(Chunk::Raw { count, .. }) = chunks.last_mut() {
                            *count += 1;
                        }
                    } else {
                        chunks.push(Chunk::Raw { start_blk: blk_idx, count: 1 });
                    }
                }
                BlockKind::Fill(pat) => {
                    let merged = matches!(chunks.last_mut(), Some(Chunk::Fill { pattern, count }) if *pattern == pat && *count < max_count);
                    if merged {
                        if let Some(Chunk::Fill { count, .. }) = chunks.last_mut() {
                            *count += 1;
                        }
                    } else {
                        chunks.push(Chunk::Fill { pattern: pat, count: 1 });
                    }
                }
                BlockKind::DontCare => {
                    let merged = matches!(chunks.last_mut(), Some(Chunk::DontCare { count }) if *count < max_count);
                    if merged {
                        if let Some(Chunk::DontCare { count }) = chunks.last_mut() {
                            *count += 1;
                        }
                    } else {
                        chunks.push(Chunk::DontCare { count: 1 });
                    }
                }
            }
            blk_idx += 1;
            if filled < buf.len() {
                break;
            }
        }
    }

    let total_chunks = u32::try_from(chunks.len())
        .map_err(|_| DnaError::format("too many chunks"))?;

    // Second pass: write sparse file.
    let mut out_file = BufWriter::new(File::create(out)?);
    let mut hdr = Vec::with_capacity(FILE_HDR_SZ as usize);
    hdr.extend_from_slice(&SPARSE_MAGIC.to_le_bytes());
    hdr.extend_from_slice(&1u16.to_le_bytes());
    hdr.extend_from_slice(&0u16.to_le_bytes());
    hdr.extend_from_slice(&FILE_HDR_SZ.to_le_bytes());
    hdr.extend_from_slice(&CHUNK_HDR_SZ.to_le_bytes());
    hdr.extend_from_slice(&block_size.to_le_bytes());
    hdr.extend_from_slice(&total_blks.to_le_bytes());
    hdr.extend_from_slice(&total_chunks.to_le_bytes());
    hdr.extend_from_slice(&0u32.to_le_bytes());
    out_file.write_all(&hdr)?;

    let mut in_file = File::open(input)?;
    let mut buf = vec![0u8; block_size as usize];

    let write_chunk_hdr = |w: &mut BufWriter<File>, typ: u16, chunk_sz: u32, total_sz: u32| -> Result<()> {
        let mut ch = Vec::with_capacity(12);
        ch.extend_from_slice(&typ.to_le_bytes());
        ch.extend_from_slice(&0u16.to_le_bytes());
        ch.extend_from_slice(&chunk_sz.to_le_bytes());
        ch.extend_from_slice(&total_sz.to_le_bytes());
        w.write_all(&ch)?;
        Ok(())
    };

    for chunk in &chunks {
        match *chunk {
            Chunk::Raw { start_blk, count } => {
                let total_sz_u64 = CHUNK_HDR_SZ as u64 + count * blk;
                let total_sz = u32::try_from(total_sz_u64)
                    .map_err(|_| DnaError::format("chunk too large"))?;
                let chunk_sz = u32::try_from(count)
                    .map_err(|_| DnaError::format("chunk too large"))?;
                write_chunk_hdr(&mut out_file, CHUNK_TYPE_RAW, chunk_sz, total_sz)?;
                in_file.seek(SeekFrom::Start(start_blk * blk))?;
                for _ in 0..count {
                    for b in buf.iter_mut() {
                        *b = 0;
                    }
                    let mut filled: usize = 0;
                    while filled < buf.len() {
                        match in_file.read(&mut buf[filled..]) {
                            Ok(0) => break,
                            Ok(n) => filled += n,
                            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                            Err(e) => return Err(e.into()),
                        }
                    }
                    out_file.write_all(&buf)?;
                    if filled < buf.len() {
                        // Remaining blocks in this chunk cannot exist for a
                        // well-formed raw file (only last block is partial),
                        // but zero-padding above handles it regardless.
                    }
                }
            }
            Chunk::Fill { pattern, count } => {
                let chunk_sz = u32::try_from(count)
                    .map_err(|_| DnaError::format("chunk too large"))?;
                write_chunk_hdr(&mut out_file, CHUNK_TYPE_FILL, chunk_sz, CHUNK_HDR_SZ as u32 + 4)?;
                out_file.write_all(&pattern.to_le_bytes())?;
            }
            Chunk::DontCare { count } => {
                let chunk_sz = u32::try_from(count)
                    .map_err(|_| DnaError::format("chunk too large"))?;
                write_chunk_hdr(&mut out_file, CHUNK_TYPE_DONT_CARE, chunk_sz, CHUNK_HDR_SZ as u32)?;
            }
        }
    }
    out_file.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::{Read, Seek, SeekFrom};
    use std::path::Path;

    fn synthetic_raw() -> Vec<u8> {
        let blk = 4096usize;
        let mut v = Vec::new();
        for i in 0..37u32 {
            match i % 5 {
                0 => v.extend(std::iter::repeat(0u8).take(blk)),
                1 => {
                    let pat = 0xAABBCCDDu32.to_le_bytes();
                    for _ in 0..(blk / 4) {
                        v.extend_from_slice(&pat);
                    }
                }
                2 => {
                    let mut state = 0x1234_5678u32 ^ i.wrapping_mul(0x9E37_79B9);
                    for _ in 0..blk {
                        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                        v.push((state >> 24) as u8);
                    }
                }
                3 => {
                    let pat = 0x11223344u32.to_le_bytes();
                    for _ in 0..(blk / 4) {
                        v.extend_from_slice(&pat);
                    }
                }
                _ => {
                    let mut state = 0xDEAD_BEEFu32 ^ i.wrapping_mul(0x1234_5678);
                    for _ in 0..blk {
                        state = state.wrapping_mul(22695477).wrapping_add(1);
                        v.push((state >> 16) as u8);
                    }
                }
            }
        }
        // Partial tail block.
        for i in 0..100u32 {
            v.push(((i * 37 + 11) % 256) as u8);
        }
        v
    }

    fn padded(raw: &[u8], blk: usize) -> Vec<u8> {
        let mut exp = raw.to_vec();
        let n = exp.len().div_ceil(blk) * blk;
        exp.resize(n, 0);
        exp
    }

    fn chunk_types(path: &Path) -> Vec<u16> {
        let mut f = File::open(path).unwrap();
        let hdr = read_header(&mut f).unwrap();
        let mut out = Vec::new();
        for _ in 0..hdr.total_chunks {
            let mut h = [0u8; 12];
            f.read_exact(&mut h).unwrap();
            let typ = u16::from_le_bytes(h[0..2].try_into().unwrap());
            let total_sz = u32::from_le_bytes(h[8..12].try_into().unwrap()) as i64;
            out.push(typ);
            let skip = total_sz - 12;
            if skip > 0 {
                f.seek(SeekFrom::Current(skip)).unwrap();
            }
        }
        out
    }

    fn data_block(seed: u32, blk: usize) -> Vec<u8> {
        let mut state = seed;
        let mut v = Vec::with_capacity(blk);
        for _ in 0..blk {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            v.push((state >> 24) as u8);
        }
        v
    }

    #[test]
    fn roundtrip_normal_and_hole() {
        let dir = tempfile::tempdir().unwrap();
        let raw = synthetic_raw();
        let raw_path = dir.path().join("raw.img");
        fs::write(&raw_path, &raw).unwrap();

        for &(blk_sz, hole) in &[(4096u32, false), (4096u32, true), (1024u32, false), (1024u32, true)] {
            let sp = dir.path().join(format!("sp_{blk_sz}_{hole}.img"));
            let out = dir.path().join(format!("out_{blk_sz}_{hole}.img"));
            img2simg(&raw_path, &sp, blk_sz, hole).unwrap();
            assert!(is_sparse(&sp));
            let types = chunk_types(&sp);
            if hole {
                assert!(types.contains(&CHUNK_TYPE_DONT_CARE), "hole mode must have DONT_CARE: {types:04X?}");
            } else {
                assert!(types.contains(&CHUNK_TYPE_FILL), "normal mode must have FILL: {types:04X?}");
                assert!(!types.contains(&CHUNK_TYPE_DONT_CARE), "normal mode must not have DONT_CARE");
            }
            simg2img(&[sp], &out).unwrap();
            let got = fs::read(&out).unwrap();
            let expected = padded(&raw, blk_sz as usize);
            assert_eq!(got, expected, "roundtrip blk={blk_sz} hole={hole}");
        }
    }

    #[test]
    fn multi_input_overlay() {
        let dir = tempfile::tempdir().unwrap();
        let blk = 1024usize;
        let mut a = Vec::new();
        a.extend(data_block(0x1111, blk));
        a.extend(data_block(0x2222, blk));
        a.extend(std::iter::repeat(0u8).take(blk * 2));
        let mut b = Vec::new();
        b.extend(std::iter::repeat(0u8).take(blk * 2));
        b.extend(data_block(0x3333, blk));
        b.extend(data_block(0x4444, blk));

        let a_raw = dir.path().join("a.raw");
        let b_raw = dir.path().join("b.raw");
        fs::write(&a_raw, &a).unwrap();
        fs::write(&b_raw, &b).unwrap();
        let a_sp = dir.path().join("a.sp");
        let b_sp = dir.path().join("b.sp");
        img2simg(&a_raw, &a_sp, blk as u32, true).unwrap();
        img2simg(&b_raw, &b_sp, blk as u32, true).unwrap();
        assert!(chunk_types(&a_sp).contains(&CHUNK_TYPE_DONT_CARE));
        assert!(chunk_types(&b_sp).contains(&CHUNK_TYPE_DONT_CARE));

        let mut expected = a.clone();
        expected[blk * 2..].copy_from_slice(&b[blk * 2..]);

        let out = dir.path().join("combined.img");
        simg2img(&[a_sp, b_sp], &out).unwrap();
        assert_eq!(fs::read(&out).unwrap(), expected);
    }

    #[test]
    fn bad_magic_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("bad.img");
        fs::write(&p, vec![0u8; 64]).unwrap();
        let mut f = File::open(&p).unwrap();
        assert!(read_header(&mut f).is_err());
        assert!(!is_sparse(&p));
        let out = dir.path().join("out.img");
        assert!(simg2img(&[p], &out).is_err());
    }

    #[test]
    fn simg2img_file_and_trailing_dont_care() {
        let dir = tempfile::tempdir().unwrap();
        let blk = 1024u32;
        let mut raw = data_block(0x9999, blk as usize);
        raw.extend(std::iter::repeat(0u8).take(blk as usize * 2));
        let raw_path = dir.path().join("r.img");
        fs::write(&raw_path, &raw).unwrap();
        let sp = dir.path().join("r.sp");
        img2simg(&raw_path, &sp, blk, true).unwrap();
        let out_path = dir.path().join("r.out");
        let mut out = File::create(&out_path).unwrap();
        simg2img_file(&sp, &mut out).unwrap();
        assert_eq!(out.metadata().unwrap().len(), raw.len() as u64);
        drop(out);
        assert_eq!(fs::read(&out_path).unwrap(), raw);
    }
}
