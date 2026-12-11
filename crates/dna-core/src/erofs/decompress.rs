//! EROFS decompression: LZ4 (raw block), MicroLZMA, raw DEFLATE, ZSTD.

use crate::{DnaError, Result};

pub const ALG_LZ4: u8 = 0;
pub const ALG_LZMA: u8 = 1;
pub const ALG_DEFLATE: u8 = 2;
pub const ALG_ZSTD: u8 = 3;
pub const DEFAULT_LZMA_DICT_SIZE: usize = 8 * 1024 * 1024;

pub fn decompress(alg: u8, input: &[u8], out_len: usize, partial: bool) -> Result<Vec<u8>> {
    decompress_with_dict(alg, input, out_len, partial, DEFAULT_LZMA_DICT_SIZE)
}

pub fn decompress_with_dict(
    alg: u8,
    input: &[u8],
    out_len: usize,
    partial: bool,
    lzma_dict_size: usize,
) -> Result<Vec<u8>> {
    match alg {
        ALG_LZ4 => decompress_lz4(input, out_len, partial),
        ALG_LZMA => decompress_lzma(input, out_len, partial, lzma_dict_size),
        ALG_DEFLATE => decompress_deflate(input, out_len, partial),
        ALG_ZSTD => decompress_zstd(input, out_len, partial),
        other => Err(DnaError::unsupported(format!(
            "erofs: unsupported compression algorithm {other}"
        ))),
    }
}

// ---------------------------------------------------------------------------
// LZ4
// ---------------------------------------------------------------------------

fn decompress_lz4(input: &[u8], out_len: usize, partial: bool) -> Result<Vec<u8>> {
    if out_len == 0 {
        return Ok(Vec::new());
    }
    let mut buf = vec![0u8; out_len];
    match lz4_flex::block::decompress_into(input, &mut buf) {
        Ok(n) => {
            buf.truncate(n);
            return Ok(buf);
        }
        Err(e) => {
            if partial {
                return decode_lz4_tolerant(input, out_len, true);
            }
            if let Ok(v) = decode_lz4_tolerant(input, out_len, false) {
                if v.len() == out_len {
                    return Ok(v);
                }
            }
            return Err(DnaError::format(format!(
                "erofs: lz4 decompress failed: {e}"
            )));
        }
    }
}

fn decode_lz4_tolerant(input: &[u8], out_len: usize, partial: bool) -> Result<Vec<u8>> {
    let mut out: Vec<u8> = Vec::with_capacity(out_len);
    let mut ip = 0usize;
    let err = |msg: &str| DnaError::format(format!("erofs: lz4 tolerant decode: {msg}"));
    while ip < input.len() && out.len() < out_len {
        let token = input[ip];
        ip += 1;
        let mut lit_len = (token >> 4) as usize;
        if lit_len == 15 {
            loop {
                if ip >= input.len() {
                    if partial {
                        break;
                    }
                    return Err(err("truncated literal length"));
                }
                let b = input[ip];
                ip += 1;
                lit_len += b as usize;
                if b != 255 {
                    break;
                }
            }
        }
        let lit_take = lit_len.min(input.len().saturating_sub(ip)).min(out_len - out.len());
        if lit_take > 0 {
            out.extend_from_slice(&input[ip..ip + lit_take]);
            ip += lit_len;
            if lit_take < lit_len {
                break;
            }
        }
        if ip >= input.len() || out.len() >= out_len {
            break;
        }
        if ip + 2 > input.len() {
            if partial {
                break;
            }
            return Err(err("truncated offset"));
        }
        let offset = u16::from_le_bytes([input[ip], input[ip + 1]]) as usize;
        ip += 2;
        if offset == 0 || offset > out.len() {
            if partial && out.len() > 0 {
                break;
            }
            return Err(err("invalid offset"));
        }
        let mut match_len = (token & 0xF) as usize + 4;
        if (token & 0xF) == 15 {
            loop {
                if ip >= input.len() {
                    if partial {
                        break;
                    }
                    return Err(err("truncated match length"));
                }
                let b = input[ip];
                ip += 1;
                match_len += b as usize;
                if b != 255 {
                    break;
                }
            }
        }
        let start = out.len() - offset;
        for i in 0..match_len {
            if out.len() >= out_len {
                break;
            }
            let b = out[start + i];
            out.push(b);
        }
    }
    if !partial && out.len() != out_len {
        if out.len() < out_len && ip < input.len() {
            return Err(err("output shorter than expected"));
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// MicroLZMA (EROFS LZMA)
// ---------------------------------------------------------------------------

fn decompress_lzma(input: &[u8], out_len: usize, _partial: bool, dict_size: usize) -> Result<Vec<u8>> {
    use std::io::{Cursor, Read};

    if input.is_empty() {
        return Err(DnaError::format("erofs: empty lzma input"));
    }
    if out_len == 0 {
        return Ok(Vec::new());
    }
    // MicroLZMA: first byte is bitwise-NOT of LZMA props byte and
    // replaces the range coder's leading 0x00 byte.
    let props = !input[0];
    let lc = (props % 9) as u32;
    let rest = props / 9;
    let lp = (rest % 5) as u32;
    let pb = (rest / 5) as u32;
    if props >= 9 * 5 * 5 || lc + lp > 4 || pb > 4 {
        return Err(DnaError::format(format!(
            "erofs: invalid lzma props byte {props:#x}"
        )));
    }
    let dict = if dict_size == 0 {
        DEFAULT_LZMA_DICT_SIZE
    } else {
        dict_size
    };
    let dict_u32 = u32::try_from(dict).unwrap_or(u32::MAX);

    // Reconstruct the raw LZMA1 stream: restore leading 0x00.
    let mut raw = Vec::with_capacity(input.len());
    raw.push(0u8);
    raw.extend_from_slice(&input[1..]);

    let mut reader = lzma_rust2::LzmaReader::new_with_props(
        Cursor::new(raw),
        out_len as u64,
        props,
        dict_u32,
        None,
    )
    .map_err(|e| DnaError::format(format!("erofs: lzma raw decoder: {e}")))?;

    let mut out = Vec::with_capacity(out_len);
    reader
        .by_ref()
        .take(out_len as u64)
        .read_to_end(&mut out)
        .map_err(|e| DnaError::format(format!("erofs: lzma decode: {e}")))?;
    out.truncate(out_len);
    Ok(out)
}

// ---------------------------------------------------------------------------
// DEFLATE (raw)
// ---------------------------------------------------------------------------

fn decompress_deflate(input: &[u8], out_len: usize, _partial: bool) -> Result<Vec<u8>> {
    use flate2::{Decompress, FlushDecompress, Status};
    if out_len == 0 {
        return Ok(Vec::new());
    }
    let mut dec = Decompress::new(false);
    let mut out = vec![0u8; out_len];
    loop {
        let in_before = dec.total_in();
        let out_before = dec.total_out();
        let in_slice = &input[in_before as usize..];
        let out_slice = &mut out[out_before as usize..];
        let status = dec
            .decompress(in_slice, out_slice, FlushDecompress::None)
            .map_err(|e| DnaError::format(format!("erofs: deflate decode: {e}")))?;
        if dec.total_out() as usize >= out_len {
            out.truncate(out_len);
            return Ok(out);
        }
        if status == Status::StreamEnd {
            break;
        }
        if dec.total_in() == in_before && dec.total_out() == out_before {
            break;
        }
        if dec.total_in() as usize >= input.len() {
            break;
        }
    }
    out.truncate(dec.total_out() as usize);
    Ok(out)
}

// ---------------------------------------------------------------------------
// ZSTD (pure-Rust decoding via ruzstd; zstd crate is encode-only)
// ---------------------------------------------------------------------------

fn decompress_zstd(input: &[u8], out_len: usize, _partial: bool) -> Result<Vec<u8>> {
    use std::io::Read;
    if out_len == 0 {
        return Ok(Vec::new());
    }
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(input)
        .map_err(|e| DnaError::format(format!("erofs: zstd decoder: {e}")))?;
    let mut out = Vec::with_capacity(out_len);
    decoder
        .by_ref()
        .take(out_len as u64)
        .read_to_end(&mut out)
        .map_err(|e| DnaError::format(format!("erofs: zstd decode: {e}")))?;
    out.truncate(out_len);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lz4_roundtrip() {
        let data: Vec<u8> = (0..10000u32).map(|i| ((i * 7) % 251) as u8).collect();
        let compressed = lz4_flex::block::compress(&data);
        let out = decompress(ALG_LZ4, &compressed, data.len(), false).unwrap();
        assert_eq!(out, data);
    }

    #[test]
    fn lz4_partial_shorter_output_allowed() {
        let data = b"hello hello hello hello world world world".to_vec();
        let compressed = lz4_flex::block::compress(&data);
        let out = decompress(ALG_LZ4, &compressed, 10, true).unwrap();
        assert!(out.len() <= 10);
        assert_eq!(&out[..], &data[..out.len()]);
    }

    #[test]
    fn deflate_roundtrip() {
        use std::io::Write;
        let data: Vec<u8> = (0..5000u32).map(|i| (i % 173) as u8).collect();
        let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(&data).unwrap();
        let compressed = enc.finish().unwrap();
        let out = decompress(ALG_DEFLATE, &compressed, data.len(), false).unwrap();
        assert_eq!(out, data);
    }

    #[test]
    fn zstd_roundtrip() {
        // zstd crate allowed only for encoding; decoding must be ruzstd.
        let data: Vec<u8> = (0..8000u32).map(|i| ((i / 13) % 256) as u8).collect();
        let compressed = zstd::bulk::compress(&data, 3).unwrap();
        let out = decompress(ALG_ZSTD, &compressed, data.len(), false).unwrap();
        assert_eq!(out, data);
    }

    #[test]
    fn microlzma_roundtrip() {
        use std::io::Write;

        let data: Vec<u8> = (0..9000u32).map(|i| ((i * 31) % 256) as u8).collect();
        // Raw LZMA1 (no header, no end marker; decoder knows size).
        let mut opts = lzma_rust2::LzmaOptions::default();
        opts.dict_size = (8 * 1024 * 1024) as u32;
        opts.lc = 3;
        opts.lp = 0;
        opts.pb = 2;
        let props = opts.get_props();
        assert_eq!(props, 93);
        let mut writer = lzma_rust2::LzmaWriter::new_no_header(Vec::new(), &opts, false).unwrap();
        writer.write_all(&data).unwrap();
        let encoded = writer.finish().unwrap();
        assert!(!encoded.is_empty());
        // Raw LZMA1 starts with 0x00; MicroLZMA replaces it with !props.
        assert_eq!(encoded[0], 0, "raw LZMA1 must start with 0x00");

        let mut microlzma = Vec::with_capacity(encoded.len() + 1);
        microlzma.push(!props);
        microlzma.extend_from_slice(&encoded[1..]);

        let out = decompress(ALG_LZMA, &microlzma, data.len(), false).unwrap();
        assert_eq!(out, data);
    }
}
