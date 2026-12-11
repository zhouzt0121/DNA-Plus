//! zstd compress/decompress used by `dna zstd`.
//!
//! Decoding uses ruzstd (pure Rust), encoding uses the `zstd` crate
//! (the one allowed C exception, encoding only).

use crate::{DnaError, Result};
use std::fs::File;
use std::io::{Cursor, Read, Write};
use std::path::Path;

pub fn compress_stream<R: Read, W: Write>(
    reader: R,
    writer: W,
    level: i32,
    threads: u32,
) -> Result<()> {
    let mut reader = reader;
    let mut encoder = zstd::stream::Encoder::new(writer, level)
        .map_err(|e| DnaError::format(format!("zstd compress failed: {e}")))?;
    if threads > 1 {
        encoder
            .multithread(threads)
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
}
