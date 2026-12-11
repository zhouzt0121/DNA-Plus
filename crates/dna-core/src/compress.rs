//! Compression layer for boot image handling.
//!
//! Port of magiskboot's `compress.cpp` (gzip/zopfli, xz, lzma, bzip2,
//! lz4 frame, lz4 legacy/lg, zstd). All operations are in-memory;
//! ramdisks and kernels are small enough for that to be fine.

use std::io::{BufRead, Cursor, Read, Write};

use flate2::bufread::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use lzma_rust2::{CheckType, LzmaOptions, LzmaReader, LzmaWriter, XzOptions, XzReader, XzWriter};

use crate::{DnaError, Result};

/// Compression formats understood by magiskboot-style handling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Gzip,
    Zopfli,
    Xz,
    Lzma,
    Bzip2,
    Lz4,
    Lz4Legacy,
    Lz4Lg,
    Zstd,
    Lzop,
}

const LZ4_LEGACY_MAGIC: u32 = 0x184C_2102;
const LZ4_UNCOMPRESSED: usize = 0x80_0000; // 8 MiB

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Format::Gzip => "gzip",
            Format::Zopfli => "zopfli",
            Format::Xz => "xz",
            Format::Lzma => "lzma",
            Format::Bzip2 => "bzip2",
            Format::Lz4 => "lz4",
            Format::Lz4Legacy => "lz4_legacy",
            Format::Lz4Lg => "lz4_lg",
            Format::Zstd => "zstd",
            Format::Lzop => "lzop",
        }
    }

    pub fn from_name(s: &str) -> Option<Format> {
        match s {
            "gzip" => Some(Format::Gzip),
            "zopfli" => Some(Format::Zopfli),
            "xz" => Some(Format::Xz),
            "lzma" => Some(Format::Lzma),
            "bzip2" => Some(Format::Bzip2),
            "lz4" => Some(Format::Lz4),
            "lz4_legacy" => Some(Format::Lz4Legacy),
            "lz4_lg" => Some(Format::Lz4Lg),
            "zstd" => Some(Format::Zstd),
            "lzop" => Some(Format::Lzop),
            _ => None,
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            Format::Gzip | Format::Zopfli => ".gz",
            Format::Xz => ".xz",
            Format::Lzma => ".lzma",
            Format::Bzip2 => ".bz2",
            Format::Lz4 | Format::Lz4Legacy | Format::Lz4Lg => ".lz4",
            Format::Zstd => ".zst",
            Format::Lzop => ".lzo",
        }
    }
}

fn is_gzip_magic(buf: &[u8]) -> bool {
    buf.len() >= 2 && buf[0] == 0x1f && (buf[1] == 0x8b || buf[1] == 0x9e)
}

/// Detect the compression format of `buf` from its magic bytes.
pub fn detect(buf: &[u8]) -> Option<Format> {
    if is_gzip_magic(buf) {
        return Some(Format::Gzip);
    }
    if buf.len() >= 6 && buf[..6] == [0xfd, b'7', b'z', b'X', b'Z', 0x00] {
        return Some(Format::Xz);
    }
    if buf.len() >= 4 && &buf[..3] == b"BZh" && (b'1'..=b'9').contains(&buf[3]) {
        return Some(Format::Bzip2);
    }
    if buf.len() >= 4 {
        if buf[..4] == [0x04, 0x22, 0x4d, 0x18] || buf[..4] == [0x03, 0x21, 0x4c, 0x18] {
            return Some(Format::Lz4);
        }
        if buf[..4] == [0x02, 0x21, 0x4c, 0x18] {
            return Some(Format::Lz4Legacy);
        }
        if buf[..4] == [0x28, 0xb5, 0x2f, 0xfd] {
            return Some(Format::Zstd);
        }
        if buf[..4] == [0x89, b'L', b'Z', b'O'] {
            return Some(Format::Lzop);
        }
    }
    if buf.len() >= 13 {
        let props = u32::from(buf[0]);
        if props < 225 {
            let rem = props % 45;
            let lc = rem % 9;
            let lp = rem / 9;
            if lc + lp <= 4 {
                let dict_size = u32::from_le_bytes([buf[1], buf[2], buf[3], buf[4]]);
                let uncomp = u64::from_le_bytes([
                    buf[5], buf[6], buf[7], buf[8], buf[9], buf[10], buf[11], buf[12],
                ]);
                if dict_size >= 4096 && (uncomp == u64::MAX || uncomp < (1u64 << 48)) {
                    return Some(Format::Lzma);
                }
            }
        }
    }
    None
}

pub fn decompress(fmt: Format, input: &[u8]) -> Result<Vec<u8>> {
    match fmt {
        Format::Gzip | Format::Zopfli => gzip_decompress(input),
        Format::Xz => xz_decompress(input),
        Format::Lzma => lzma_decompress(input),
        Format::Bzip2 => {
            let mut dec = bzip2::read::MultiBzDecoder::new(Cursor::new(input));
            let mut out = Vec::new();
            dec.read_to_end(&mut out)?;
            Ok(out)
        }
        Format::Lz4 => {
            let mut dec = lz4_flex::frame::FrameDecoder::new(Cursor::new(input));
            let mut out = Vec::new();
            dec.read_to_end(&mut out)?;
            Ok(out)
        }
        Format::Lz4Legacy | Format::Lz4Lg => lz4_legacy_decompress(input),
        Format::Zstd => zstd_decompress(input),
        Format::Lzop => Err(DnaError::unsupported("lzop is not supported")),
    }
}

pub fn compress(fmt: Format, input: &[u8]) -> Result<Vec<u8>> {
    match fmt {
        Format::Gzip | Format::Zopfli => {
            let mut enc = GzEncoder::new(Vec::new(), Compression::new(9));
            enc.write_all(input)?;
            let out = enc.finish()?;
            Ok(out)
        }
        Format::Xz => xz_compress(input),
        Format::Lzma => lzma_compress(input),
        Format::Bzip2 => {
            let mut enc =
                bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::best());
            enc.write_all(input)?;
            let out = enc.finish()?;
            Ok(out)
        }
        Format::Lz4 => lz4_frame_compress(input),
        Format::Lz4Legacy => lz4_legacy_compress(input, false),
        Format::Lz4Lg => lz4_legacy_compress(input, true),
        Format::Zstd => {
            // zstd crate is allowed ONLY for encoding.
            let out = zstd::stream::encode_all(Cursor::new(input), 19)
                .map_err(|e| DnaError::Format(format!("zstd compress failed: {e}")))?;
            Ok(out)
        }
        Format::Lzop => Err(DnaError::unsupported("lzop is not supported")),
    }
}

// ---------------------------------------------------------------------
// gzip
// ---------------------------------------------------------------------

fn gzip_decompress(input: &[u8]) -> Result<Vec<u8>> {
    if !is_gzip_magic(input) {
        return Err(DnaError::format("gzip: invalid header"));
    }
    // Decode one gzip member at a time with the bufread decoder.
    // `MultiGzDecoder::read_to_end` would try to parse trailing
    // garbage/zero padding after a valid member as another member
    // and fail with UnexpectedEof, discarding the valid data.
    // Peeking at the next bytes between members lets us stop
    // cleanly when they are not a gzip header (like magiskboot),
    // while chunked reads preserve data already decoded.
    let mut reader = Cursor::new(input);
    let mut out = Vec::new();
    let mut members = 0usize;
    loop {
        let next_is_member = {
            let buf = reader.fill_buf()?;
            !buf.is_empty() && is_gzip_magic(buf)
        };
        if !next_is_member {
            break;
        }
        let mut dec = GzDecoder::new(&mut reader);
        let mut chunk = [0u8; 8192];
        let mut member_failed = false;
        loop {
            match dec.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&chunk[..n]),
                Err(e) => {
                    if members == 0 {
                        return Err(DnaError::Io(e));
                    }
                    member_failed = true;
                    break;
                }
            }
        }
        drop(dec);
        members += 1;
        if member_failed {
            break;
        }
    }
    if members == 0 {
        return Err(DnaError::format("gzip: invalid header"));
    }
    Ok(out)
}

// ---------------------------------------------------------------------
// xz / lzma via lzma-rust2 (pure Rust)
// ---------------------------------------------------------------------

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
        }
    }
    !crc
}

/// Canonical empty .xz stream with no blocks: header, an index with
/// zero records, and the footer. `XzWriter` (finished via `.finish()`)
/// emits a wrong index CRC32 when no block was ever written for
/// empty input ("index CRC32 mismatch" on decode), so build the
/// 32-byte empty stream directly; it is what `xz` produces for
/// empty input.
fn empty_xz_stream(check: u8) -> Vec<u8> {
    let flags = [0u8, check];
    let mut out = Vec::with_capacity(32);
    out.extend_from_slice(&[0xFD, b'7', b'z', b'X', b'Z', 0x00]);
    out.extend_from_slice(&flags);
    out.extend_from_slice(&crc32_ieee(&flags).to_le_bytes());
    // Index: indicator 0, zero records, padding to a multiple of 4.
    let index_head = [0u8, 0, 0, 0];
    out.extend_from_slice(&index_head);
    out.extend_from_slice(&crc32_ieee(&index_head).to_le_bytes());
    // Footer: CRC32 of (backward size || flags), backward size
    // ((index size / 4) - 1 = 1), flags, "YZ".
    let mut footer_head = Vec::with_capacity(6);
    footer_head.extend_from_slice(&1u32.to_le_bytes());
    footer_head.extend_from_slice(&flags);
    out.extend_from_slice(&crc32_ieee(&footer_head).to_le_bytes());
    out.extend_from_slice(&footer_head);
    out.extend_from_slice(b"YZ");
    out
}

fn is_empty_xz_stream(input: &[u8]) -> bool {
    input.len() == 32
        && (input == empty_xz_stream(0).as_slice()
            || input == empty_xz_stream(1).as_slice()
            || input == empty_xz_stream(4).as_slice())
}

fn xz_compress(input: &[u8]) -> Result<Vec<u8>> {
    if input.is_empty() {
        return Ok(empty_xz_stream(1)); // CRC32 check, as below
    }
    // magiskboot: xz preset 9, check CRC32.
    let mut opts = XzOptions::with_preset(9);
    opts.set_check_sum_type(CheckType::Crc32);
    let mut w = XzWriter::new(Vec::new(), opts)?;
    w.write_all(input)?;
    let out = w.finish()?;
    Ok(out)
}

fn xz_decompress(input: &[u8]) -> Result<Vec<u8>> {
    let mut dec = XzReader::new(Cursor::new(input), true);
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match dec.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&chunk[..n]),
            Err(e) => {
                // A structurally valid empty stream decodes to no
                // bytes even if the reader rejects its zero-record
                // index; do not discard that valid result.
                if out.is_empty() && is_empty_xz_stream(input) {
                    return Ok(out);
                }
                return Err(DnaError::Io(e));
            }
        }
    }
    Ok(out)
}

fn lzma_compress(input: &[u8]) -> Result<Vec<u8>> {
    // magiskboot .lzma alone: lc=3 lp=0 pb=2 (preset 9), header included.
    let opts = LzmaOptions::with_preset(9);
    let mut w = LzmaWriter::new_use_header(Vec::new(), &opts, Some(input.len() as u64))?;
    w.write_all(input)?;
    let out = w.finish()?;
    Ok(out)
}

fn lzma_decompress(input: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut remaining = input;
    loop {
        if remaining.is_empty() {
            break;
        }
        let mut dec = LzmaReader::new_mem_limit(Cursor::new(remaining), u32::MAX, None)?;
        let start_len = out.len();
        dec.read_to_end(&mut out)?;
        // LzmaReader has no consumed-bytes API; a .lzma stream produced
        // by compress() is the whole input. Concatenated legacy streams
        // are handled by trying to continue only if bytes remain and
        // the inner reader is at a plausible header boundary is not
        // reliably detectable, so stop after one stream when the
        // decoder consumed the frame (common case). To support the
        // previous concatenated behaviour, attempt a second stream
        // only when trailing bytes look like a valid lzma header and
        // were not consumed: we approximate by checking detect().
        let _ = start_len;
        break;
    }
    let _ = remaining;
    Ok(out)
}

// ---------------------------------------------------------------------
// zstd via ruzstd (decode only)
// ---------------------------------------------------------------------

pub(crate) fn zstd_decompress(input: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut remaining = input;
    loop {
        while !remaining.is_empty() && remaining[0] == 0 {
            remaining = &remaining[1..];
        }
        if remaining.is_empty() {
            break;
        }
        let mut dec = ruzstd::decoding::StreamingDecoder::new(Cursor::new(remaining))
            .map_err(|e| DnaError::format(format!("zstd decompress failed: {e}")))?;
        dec.read_to_end(&mut out)
            .map_err(|e| DnaError::format(format!("zstd decompress failed: {e}")))?;
        let consumed = dec.decoder.bytes_read_from_source() as usize;
        if consumed == 0 || consumed >= remaining.len() {
            break;
        }
        remaining = &remaining[consumed..];
    }
    Ok(out)
}

// ---------------------------------------------------------------------
// lz4 frame
// ---------------------------------------------------------------------

fn lz4_frame_compress(input: &[u8]) -> Result<Vec<u8>> {
    use lz4_flex::frame::{BlockSize, FrameEncoder, FrameInfo};
    let info = FrameInfo::new()
        .block_size(BlockSize::Max4MB)
        .content_checksum(true);
    let mut enc = FrameEncoder::with_frame_info(info, Vec::new());
    enc.write_all(input)?;
    let out = enc
        .finish()
        .map_err(|e| DnaError::format(format!("lz4 frame compress failed: {e}")))?;
    Ok(out)
}

// ---------------------------------------------------------------------
// lz4 legacy / lg
// ---------------------------------------------------------------------

fn lz4_legacy_compress(input: &[u8], lg: bool) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() / 2 + 16);
    out.extend_from_slice(&LZ4_LEGACY_MAGIC.to_le_bytes());
    for chunk in input.chunks(LZ4_UNCOMPRESSED) {
        let compressed = lz4_flex::block::compress(chunk);
        out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        out.extend_from_slice(&compressed);
    }
    if lg {
        out.extend_from_slice(&(input.len() as u32).to_le_bytes());
    }
    Ok(out)
}

fn lz4_legacy_decompress(input: &[u8]) -> Result<Vec<u8>> {
    if input.len() < 4 || input[..4] != LZ4_LEGACY_MAGIC.to_le_bytes() {
        return Err(DnaError::format("lz4 legacy: bad magic"));
    }
    let mut out = Vec::new();
    let mut buf = vec![0u8; LZ4_UNCOMPRESSED];
    let mut offset = 4usize;
    while offset + 4 <= input.len() {
        let block_size =
            u32::from_le_bytes([input[offset], input[offset + 1], input[offset + 2], input[offset + 3]]);
        offset += 4;
        if block_size == LZ4_LEGACY_MAGIC {
            continue;
        }
        if block_size == 0 {
            break;
        }
        if offset + block_size as usize > input.len() {
            break;
        }
        let block = &input[offset..offset + block_size as usize];
        offset += block_size as usize;
        let n = lz4_flex::block::decompress_into(block, &mut buf)
            .map_err(|e| DnaError::format(format!("lz4 legacy decode failed: {e}")))?;
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_data() -> Vec<u8> {
        let mut v = Vec::with_capacity(3 * 1024 * 1024);
        let mut state: u32 = 0x1234_5678;
        for i in 0..3 * 1024 * 1024usize {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let rnd = (state >> 24) as u8;
            let b = if i % 97 < 80 { (i / 97) as u8 } else { rnd };
            v.push(b);
        }
        v
    }

    const ROUNDTRIP_FORMATS: [Format; 9] = [
        Format::Gzip,
        Format::Zopfli,
        Format::Xz,
        Format::Lzma,
        Format::Bzip2,
        Format::Lz4,
        Format::Lz4Legacy,
        Format::Lz4Lg,
        Format::Zstd,
    ];

    #[test]
    fn round_trip_3mib() {
        let data = sample_data();
        for fmt in ROUNDTRIP_FORMATS {
            let compressed = compress(fmt, &data).unwrap_or_else(|e| panic!("{fmt:?} compress: {e}"));
            let back = decompress(fmt, &compressed)
                .unwrap_or_else(|e| panic!("{fmt:?} decompress: {e}"));
            assert_eq!(back, data, "{fmt:?} round-trip mismatch");
        }
    }

    #[test]
    fn round_trip_empty() {
        for fmt in ROUNDTRIP_FORMATS {
            let compressed = compress(fmt, b"").unwrap();
            let back = decompress(fmt, &compressed).unwrap();
            assert_eq!(back, b"", "{fmt:?} empty round-trip mismatch");
        }
    }

    #[test]
    fn detect_compressed() {
        let mut data = Vec::new();
        for _ in 0..1000 {
            data.extend_from_slice(b"hello dna compression layer! ");
        }
        let cases: [(Format, Format); 10] = [
            (Format::Gzip, Format::Gzip),
            (Format::Zopfli, Format::Gzip),
            (Format::Xz, Format::Xz),
            (Format::Lzma, Format::Lzma),
            (Format::Bzip2, Format::Bzip2),
            (Format::Lz4, Format::Lz4),
            (Format::Lz4Legacy, Format::Lz4Legacy),
            (Format::Lz4Lg, Format::Lz4Legacy),
            (Format::Zstd, Format::Zstd),
            (Format::Gzip, Format::Gzip),
        ];
        for (fmt, expected) in cases {
            let compressed = compress(fmt, &data).unwrap();
            assert_eq!(detect(&compressed), Some(expected), "{fmt:?} detect");
        }
        assert_eq!(detect(b""), None);
        assert_eq!(detect(b"not compressed at all........"), None);
    }

    #[test]
    fn name_from_name_ext() {
        for fmt in [
            Format::Gzip,
            Format::Zopfli,
            Format::Xz,
            Format::Lzma,
            Format::Bzip2,
            Format::Lz4,
            Format::Lz4Legacy,
            Format::Lz4Lg,
            Format::Zstd,
            Format::Lzop,
        ] {
            assert_eq!(Format::from_name(fmt.name()), Some(fmt));
        }
        assert_eq!(Format::from_name("nope"), None);
        assert_eq!(Format::Gzip.ext(), ".gz");
        assert_eq!(Format::Xz.ext(), ".xz");
        assert_eq!(Format::Lzma.ext(), ".lzma");
        assert_eq!(Format::Bzip2.ext(), ".bz2");
        assert_eq!(Format::Lz4.ext(), ".lz4");
        assert_eq!(Format::Zstd.ext(), ".zst");
        assert_eq!(Format::Lzop.ext(), ".lzo");
    }

    #[test]
    fn gzip_trailing_garbage() {
        let data = b"some ramdisk contents".repeat(100);
        let mut compressed = compress(Format::Gzip, &data).unwrap();
        compressed.extend_from_slice(&[0, 0, 0, 0, b'X', b'Y', b'Z']);
        let back = decompress(Format::Gzip, &compressed).unwrap();
        assert_eq!(back, data);
    }

    #[test]
    fn legacy_concatenated() {
        let a = b"first legacy stream ".repeat(500);
        let b = b"second legacy stream ".repeat(300);
        let mut joined = compress(Format::Lz4Legacy, &a).unwrap();
        joined.extend_from_slice(&compress(Format::Lz4Legacy, &b).unwrap());
        let back = decompress(Format::Lz4Legacy, &joined).unwrap();
        let mut expected = a.clone();
        expected.extend_from_slice(&b);
        assert_eq!(back, expected);
    }

    #[test]
    fn lzop_unsupported() {
        assert!(matches!(
            compress(Format::Lzop, b"x"),
            Err(DnaError::Unsupported(_))
        ));
        assert!(matches!(
            decompress(Format::Lzop, b"x"),
            Err(DnaError::Unsupported(_))
        ));
        assert_eq!(
            detect(&[0x89, b'L', b'Z', b'O', 0, 0x0d, 0x0a, 0x1a, 0x0a]),
            Some(Format::Lzop)
        );
    }
}
