//! zstd compress/decompress used by `dna zstd`.
//!
//! Decoding uses `ruzstd` (pure Rust); encoding uses `zstd-native`
//! (pure Rust port of libzstd 1.6.0, no C code, no dependencies). The
//! former C `zstd` / `zstd-sys` dependency has been removed.
//!
//! # Levels
//!
//! Levels are passed straight through to `zstd-native`, which implements
//! every level from the negative (fast) ones up to 22 and produces the
//! same bytes as libzstd. `compress_bytes` matches `zstd::bulk::compress`
//! (one-shot, content size in the frame header); `compress_stream`
//! matches `zstd::stream::Encoder` (streaming, no content size).
//!
//! # Threads
//!
//! `threads > 1` enables `zstd-native`'s multithreaded encoder
//! (`set_workers`), matching libzstd with `ZSTD_c_nbWorkers`. The CLI
//! resolves `-T0` to the number of available CPUs before calling here.

use crate::{DnaError, Result};
use std::fs::File;
use std::io::{Cursor, Read, Write};
use std::path::Path;

/// Compress `input` into a single zstd frame (pure Rust, one-shot).
///
/// Same output as the former `zstd::bulk::compress(input, level)`.
pub fn compress_bytes(input: &[u8], level: i32) -> Vec<u8> {
    zstd_native::compress(input, level).expect("zstd compress failed")
}

/// Compress an in-memory buffer the way `zstd::stream::encode_all(_, level)`
/// did (streaming frame header, no content size). Used by `compress.rs`.
pub fn compress_bytes_streamed(input: &[u8], level: i32) -> Vec<u8> {
    let mut out = Vec::new();
    compress_stream(input, &mut out, level, 1).expect("zstd compress failed");
    out
}

pub fn compress_stream<R: Read, W: Write>(
    reader: R,
    writer: W,
    level: i32,
    threads: u32,
) -> Result<()> {
    let mut reader = reader;
    let mut encoder = zstd_native::Encoder::new(writer, level);
    if threads > 1 {
        encoder
            .set_workers(threads)
            .map_err(|e| DnaError::format(format!("zstd compress failed: {e}")))?;
    }
    std::io::copy(&mut reader, &mut encoder)?;
    encoder
        .finish()
        .map_err(|e| DnaError::format(format!("zstd compress failed: {e}")))?;
    Ok(())
}

pub fn decompress_stream<R: Read, W: Write>(reader: R, writer: W) -> Result<()> {
    // Read all input so concatenated frames can be walked by offset;
    // ruzstd's StreamingDecoder decodes a single frame.
    let mut input = Vec::new();
    let mut reader = reader;
    reader.read_to_end(&mut input)?;
    let mut writer = writer;
    let mut remaining: &[u8] = &input;
    loop {
        while !remaining.is_empty() && remaining[0] == 0 {
            remaining = &remaining[1..];
        }
        if remaining.is_empty() {
            break;
        }
        let mut dec = ruzstd::decoding::StreamingDecoder::new(Cursor::new(remaining))
            .map_err(|e| DnaError::format(format!("zstd decompress failed: {e}")))?;
        std::io::copy(&mut dec, &mut writer)
            .map_err(|e| DnaError::format(format!("zstd decompress failed: {e}")))?;
        let consumed = dec.decoder.bytes_read_from_source() as usize;
        if consumed == 0 || consumed >= remaining.len() {
            break;
        }
        remaining = &remaining[consumed..];
    }
    Ok(())
}

/// Compress `input` to `output`; returns bytes written.
pub fn compress_file(input: &Path, output: &Path, level: i32, threads: u32) -> Result<u64> {
    let infile = File::open(input)?;
    let outfile = File::create(output)?;
    compress_stream(infile, outfile, level, threads)?;
    Ok(std::fs::metadata(output).map(|m| m.len()).unwrap_or(0))
}

/// Decompress `input` to `output`; returns bytes written.
pub fn decompress_file(input: &Path, output: &Path) -> Result<u64> {
    let infile = File::open(input)?;
    let outfile = File::create(output)?;
    decompress_stream(infile, outfile)?;
    Ok(std::fs::metadata(output).map(|m| m.len()).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let input = tmp.path().join("data.txt");
        let data: Vec<u8> = b"hello zstd\n".repeat(1000);
        fs::write(&input, &data).unwrap();

        let comp = tmp.path().join("data.txt.zst");
        let written = compress_file(&input, &comp, 3, 1).unwrap();
        assert!(written > 0);
        assert_eq!(written, fs::metadata(&comp).unwrap().len());
        assert!(written < data.len() as u64);

        let out = tmp.path().join("out.txt");
        let written = decompress_file(&comp, &out).unwrap();
        assert_eq!(written, data.len() as u64);
        assert_eq!(fs::read(&out).unwrap(), data);

        // High level and threads>1: accepted and honoured.
        let comp2 = tmp.path().join("data2.zst");
        compress_file(&input, &comp2, 19, 2).unwrap();
        let out2 = tmp.path().join("out2.txt");
        decompress_file(&comp2, &out2).unwrap();
        assert_eq!(fs::read(&out2).unwrap(), data);

        // Concatenated frames.
        let mut joined = fs::read(&comp).unwrap();
        joined.extend_from_slice(&fs::read(&comp2).unwrap());
        let joined_path = tmp.path().join("joined.zst");
        fs::write(&joined_path, &joined).unwrap();
        let out3 = tmp.path().join("out3.txt");
        decompress_file(&joined_path, &out3).unwrap();
        let mut expected = data.clone();
        expected.extend_from_slice(&data);
        assert_eq!(fs::read(&out3).unwrap(), expected);
    }

    #[test]
    fn compress_bytes_roundtrip_all_levels() {
        let data: Vec<u8> = (0..5000u32).map(|i| ((i * 7) % 256) as u8).collect();
        for level in [1, 3, 9, 19, 22] {
            let compressed = compress_bytes(&data, level);
            assert!(!compressed.is_empty(), "level {level}");
            let mut out = Vec::new();
            decompress_stream(compressed.as_slice(), &mut out).unwrap();
            assert_eq!(out, data, "level {level}");
        }
    }

    #[test]
    fn levels_are_honoured() {
        // Text-like data where higher levels compress noticeably better.
        let mut data = Vec::new();
        let mut x: u32 = 12345;
        let words = ["fn ", "let ", "return ", "struct ", "value ", "buffer ", "level ", "match ", "
"];
        while data.len() < 400_000 {
            x = x.wrapping_mul(1103515245).wrapping_add(12345);
            data.extend_from_slice(words[(x >> 16) as usize % words.len()].as_bytes());
        }
        let sizes: Vec<usize> = [1, 3, 19].iter().map(|&l| compress_bytes(&data, l).len()).collect();
        assert!(sizes[1] < sizes[0], "level 3 ({}) should beat level 1 ({})", sizes[1], sizes[0]);
        assert!(sizes[2] < sizes[1], "level 19 ({}) should beat level 3 ({})", sizes[2], sizes[1]);

        // Streaming: level 19 smaller than level 1, and -T2 output decodes.
        let stream = |level: i32, threads: u32| {
            let mut out = Vec::new();
            compress_stream(data.as_slice(), &mut out, level, threads).unwrap();
            out
        };
        let s1 = stream(1, 1);
        let s19 = stream(19, 1);
        assert!(s19.len() < s1.len());
        let mt = stream(3, 2);
        let mut out = Vec::new();
        decompress_stream(mt.as_slice(), &mut out).unwrap();
        assert_eq!(out, data);
    }
}
