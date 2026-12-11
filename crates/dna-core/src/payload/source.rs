use crate::{DnaError, Result};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

pub struct PayloadHeader {
    pub version: u64,
    pub manifest_size: u64,
    pub metadata_signature_size: u32,
    pub header_len: u64,
    pub big_endian: bool,
}

pub struct PayloadSource {
    pub file: File,
    pub payload_offset: u64,
    pub payload_len: u64,
    pub header: PayloadHeader,
    pub manifest: Vec<u8>,
    pub data_begin: u64,
}

#[cfg(unix)]
pub fn read_exact_at(file: &File, buf: &mut [u8], off: u64) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.read_exact_at(buf, off)
}

#[cfg(windows)]
pub fn read_exact_at(file: &File, buf: &mut [u8], off: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    let mut done = 0usize;
    while done < buf.len() {
        let n = file.seek_read(&mut buf[done..], off + done as u64)?;
        if n == 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "seek_read hit EOF"));
        }
        done += n;
    }
    Ok(())
}

#[cfg(unix)]
pub fn write_all_at(file: &File, buf: &[u8], off: u64) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.write_all_at(buf, off)
}

#[cfg(windows)]
pub fn write_all_at(file: &File, buf: &[u8], off: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    let mut done = 0usize;
    while done < buf.len() {
        let n = file.seek_write(&buf[done..], off + done as u64)?;
        if n == 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::WriteZero, "seek_write wrote 0 bytes"));
        }
        done += n;
    }
    Ok(())
}

const SIG_CDH: u32 = 0x0201_4b50;
const SIG_LFH: u32 = 0x0403_4b50;
const SIG_EOCD: u32 = 0x0605_4b50;
const SIG_Z64_EOCD: u32 = 0x0606_4b50;
const SIG_Z64_LOC: u32 = 0x0706_4b50;
const EOCD_MIN: usize = 22;
const CDH_MIN: usize = 46;
const LFH_MIN: usize = 30;
const MAX_COMMENT: u64 = 0xffff;
const Z64_MAGIC: u64 = 0xffff_ffff;
const MAX_MANIFEST: u64 = 64 * 1024 * 1024;

fn u16le(b: &[u8], p: usize) -> u16 {
    u16::from_le_bytes([b[p], b[p + 1]])
}
fn u32le(b: &[u8], p: usize) -> u32 {
    u32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]])
}
fn u64le(b: &[u8], p: usize) -> u64 {
    u64::from_le_bytes(b[p..p + 8].try_into().unwrap())
}
fn u64be(b: &[u8], p: usize) -> u64 {
    u64::from_be_bytes(b[p..p + 8].try_into().unwrap())
}
fn u32be(b: &[u8], p: usize) -> u32 {
    u32::from_be_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]])
}

struct ZipEntry {
    method: u16,
    uncompressed_size: u64,
    local_header_offset: u64,
    data_offset: u64,
}

fn locate_payload_in_zip(file: &File, file_len: u64) -> Result<ZipEntry> {
    if file_len < EOCD_MIN as u64 {
        return Err(DnaError::format("file too small to be a zip"));
    }
    let tail_len = file_len.min(MAX_COMMENT + EOCD_MIN as u64 + 20);
    let tail_off = file_len - tail_len;
    let mut tail = vec![0u8; tail_len as usize];
    read_exact_at(file, &mut tail, tail_off)?;

    // 1) find EOCD scanning backwards
    let mut eocd: Option<usize> = None;
    let mut i = tail.len() - EOCD_MIN;
    loop {
        if u32le(&tail, i) == SIG_EOCD {
            eocd = Some(i);
            break;
        }
        if i == 0 {
            break;
        }
        i -= 1;
    }
    let eocd = eocd.ok_or_else(|| DnaError::format("zip EOCD not found"))?;

    let mut cd_size = u32le(&tail, eocd + 12) as u64;
    let mut cd_offset = u32le(&tail, eocd + 16) as u64;
    let total_entries = u16le(&tail, eocd + 10);

    // 2) ZIP64
    if cd_offset == Z64_MAGIC || cd_size == Z64_MAGIC || total_entries == 0xffff {
        if eocd < 20 {
            return Err(DnaError::format("ZIP64 locator missing before EOCD"));
        }
        let loc = eocd - 20;
        if u32le(&tail, loc) != SIG_Z64_LOC {
            return Err(DnaError::format("ZIP64 locator missing before EOCD"));
        }
        let z64_off = u64le(&tail, loc + 8);
        let mut z64 = [0u8; 56];
        read_exact_at(file, &mut z64, z64_off)?;
        if u32le(&z64, 0) != SIG_Z64_EOCD {
            return Err(DnaError::format("ZIP64 EOCD signature mismatch"));
        }
        cd_size = u64le(&z64, 40);
        cd_offset = u64le(&z64, 48);
    }

    if cd_size == 0 || cd_offset.checked_add(cd_size).map(|e| e > file_len).unwrap_or(true) {
        return Err(DnaError::format(format!(
            "central directory out of range: offset={cd_offset} size={cd_size} file_len={file_len}"
        )));
    }

    // 3) walk central directory
    let mut cd = vec![0u8; cd_size as usize];
    read_exact_at(file, &mut cd, cd_offset)?;
    let mut p = 0usize;
    while p + CDH_MIN <= cd.len() && u32le(&cd, p) == SIG_CDH {
        let method = u16le(&cd, p + 10);
        let mut csize = u32le(&cd, p + 20) as u64;
        let mut usize_ = u32le(&cd, p + 24) as u64;
        let name_len = u16le(&cd, p + 28) as usize;
        let extra_len = u16le(&cd, p + 30) as usize;
        let comment_len = u16le(&cd, p + 32) as usize;
        let mut lho = u32le(&cd, p + 42) as u64;

        let name_start = p + CDH_MIN;
        let extra_start = name_start + name_len;
        if extra_start + extra_len + comment_len > cd.len() {
            break;
        }

        // 4) ZIP64 extra field 0x0001
        if usize_ == Z64_MAGIC || csize == Z64_MAGIC || lho == Z64_MAGIC {
            let extra_end = extra_start + extra_len;
            let mut q = extra_start;
            while q + 4 <= extra_end {
                let id = u16le(&cd, q);
                let sz = u16le(&cd, q + 2) as usize;
                let body = q + 4;
                if id == 0x0001 && body + sz <= extra_end {
                    let mut r = body;
                    let end = body + sz;
                    if usize_ == Z64_MAGIC && r + 8 <= end {
                        usize_ = u64le(&cd, r);
                        r += 8;
                    }
                    if csize == Z64_MAGIC && r + 8 <= end {
                        csize = u64le(&cd, r);
                        r += 8;
                    }
                    if lho == Z64_MAGIC && r + 8 <= end {
                        lho = u64le(&cd, r);
                    }
                    break;
                }
                q = body + sz;
            }
        }

        let name = &cd[name_start..name_start + name_len];
        if name == b"payload.bin" {
            // 5) local file header for the real data offset
            let mut lh = [0u8; LFH_MIN];
            read_exact_at(file, &mut lh, lho)?;
            if u32le(&lh, 0) != SIG_LFH {
                return Err(DnaError::format(format!("local file header signature mismatch at offset {lho}")));
            }
            let local_name_len = u16le(&lh, 26) as u64;
            let local_extra_len = u16le(&lh, 28) as u64;
            let data_offset = lho + LFH_MIN as u64 + local_name_len + local_extra_len;
            if data_offset.checked_add(csize).map(|e| e > file_len).unwrap_or(true) {
                return Err(DnaError::format(format!(
                    "payload.bin data range out of bounds: data_offset={data_offset} csize={csize} file_len={file_len}"
                )));
            }
            return Ok(ZipEntry {
                method,
                uncompressed_size: usize_,
                local_header_offset: lho,
                data_offset,
            });
        }
        p = extra_start + extra_len + comment_len;
    }
    Err(DnaError::format("payload.bin not found in zip"))
}

struct RawHeader {
    version: u64,
    manifest_size: u64,
    metadata_signature_size: u32,
    header_len: u64,
    big_endian: bool,
}

fn parse_header(buf: &[u8], payload_len: u64) -> Result<RawHeader> {
    if buf.len() < 24 {
        return Err(DnaError::format(format!("payload header too short: {} bytes", buf.len())));
    }
    if &buf[0..4] != b"CrAU" {
        return Err(DnaError::format(format!(
            "bad payload magic: {:02x}{:02x}{:02x}{:02x}",
            buf[0], buf[1], buf[2], buf[3]
        )));
    }

    let sane = |version: u64, manifest_size: u64, header_len: u64, sig: u64| -> bool {
        (1..=2).contains(&version)
            && manifest_size <= MAX_MANIFEST
            && header_len.checked_add(manifest_size).and_then(|v| v.checked_add(sig)).map(|v| v <= payload_len).unwrap_or(false)
    };

    // Official: big-endian v2, 24-byte header
    let be_version = u64be(buf, 4);
    let be_manifest = u64be(buf, 12);
    let be_sig = u32be(buf, 20) as u64;
    if sane(be_version, be_manifest, 24, be_sig) {
        return Ok(RawHeader {
            version: be_version,
            manifest_size: be_manifest,
            metadata_signature_size: be_sig as u32,
            header_len: 24,
            big_endian: true,
        });
    }

    // Compat: little-endian v2, 24-byte header
    let le_version = u64le(buf, 4);
    let le_manifest = u64le(buf, 12);
    let le_sig = u32le(buf, 20);
    if sane(le_version, le_manifest, 24, le_sig as u64) {
        return Ok(RawHeader {
            version: le_version,
            manifest_size: le_manifest,
            metadata_signature_size: le_sig,
            header_len: 24,
            big_endian: false,
        });
    }

    // Compat: 20-byte v1 header (no signature size), BE then LE
    if buf.len() >= 20 {
        let be1_version = u64be(buf, 4);
        let be1_manifest = u64be(buf, 12);
        if sane(be1_version, be1_manifest, 20, 0) {
            return Ok(RawHeader {
                version: be1_version,
                manifest_size: be1_manifest,
                metadata_signature_size: 0,
                header_len: 20,
                big_endian: true,
            });
        }
        let le1_version = u64le(buf, 4);
        let le1_manifest = u64le(buf, 12);
        if sane(le1_version, le1_manifest, 20, 0) {
            return Ok(RawHeader {
                version: le1_version,
                manifest_size: le1_manifest,
                metadata_signature_size: 0,
                header_len: 20,
                big_endian: false,
            });
        }
    }

    Err(DnaError::format(format!(
        "unrecognized payload header: be_version={be_version} be_manifest_size={be_manifest} le_version={le_version} le_manifest_size={le_manifest} payload_len={payload_len}"
    )))
}

pub fn open(path: &Path) -> Result<PayloadSource> {
    let mut file = File::open(path)?;
    let file_len = file.metadata()?.len();

    let mut magic = [0u8; 4];
    let payload_offset;
    let payload_len;
    if file_len >= 4 {
        file.read_exact(&mut magic)?;
        if &magic == b"PK\x03\x04" {
            let entry = locate_payload_in_zip(&file, file_len)?;
            if entry.method != 0 {
                return Err(DnaError::unsupported("payload.bin is compressed in zip; unsupported"));
            }
            let _ = entry.local_header_offset;
            payload_offset = entry.data_offset;
            payload_len = entry.uncompressed_size;
        } else {
            payload_offset = 0;
            payload_len = file_len;
        }
    } else {
        payload_offset = 0;
        payload_len = file_len;
    }

    // Header (read up to 24 bytes)
    let hdr_read = payload_len.min(24) as usize;
    let mut hdr_buf = vec![0u8; hdr_read];
    if hdr_read > 0 {
        read_exact_at(&file, &mut hdr_buf, payload_offset)?;
    }
    let raw = parse_header(&hdr_buf, payload_len)?;

    let manifest_start = payload_offset + raw.header_len;
    let mut manifest = vec![0u8; raw.manifest_size as usize];
    read_exact_at(&file, &mut manifest, manifest_start)?;
    let data_begin = manifest_start + raw.manifest_size + raw.metadata_signature_size as u64;

    Ok(PayloadSource {
        file,
        payload_offset,
        payload_len,
        header: PayloadHeader {
            version: raw.version,
            manifest_size: raw.manifest_size,
            metadata_signature_size: raw.metadata_signature_size,
            header_len: raw.header_len,
            big_endian: raw.big_endian,
        },
        manifest,
        data_begin,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn build_payload(version: u64, manifest: &[u8], sig_size: u32, big_endian: bool, v1: bool) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(b"CrAU");
        if big_endian {
            v.extend_from_slice(&version.to_be_bytes());
            v.extend_from_slice(&(manifest.len() as u64).to_be_bytes());
        } else {
            v.extend_from_slice(&version.to_le_bytes());
            v.extend_from_slice(&(manifest.len() as u64).to_le_bytes());
        }
        if !v1 {
            if big_endian {
                v.extend_from_slice(&sig_size.to_be_bytes());
            } else {
                v.extend_from_slice(&sig_size.to_le_bytes());
            }
        }
        v.extend_from_slice(manifest);
        v.extend_from_slice(&vec![0xAB; sig_size as usize]);
        v.extend_from_slice(b"DATA_BLOB_PAYLOAD");
        v
    }

    fn write_tmp(dir: &tempfile::TempDir, name: &str, data: &[u8]) -> std::path::PathBuf {
        let p = dir.path().join(name);
        let mut f = File::create(&p).unwrap();
        f.write_all(data).unwrap();
        p
    }

    #[test]
    fn raw_be_v2() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = b"manifest-bytes-here";
        let blob = build_payload(2, manifest, 256, true, false);
        let p = write_tmp(&dir, "raw.bin", &blob);
        let src = open(&p).unwrap();
        assert_eq!(src.header.version, 2);
        assert!(src.header.big_endian);
        assert_eq!(src.header.header_len, 24);
        assert_eq!(src.header.metadata_signature_size, 256);
        assert_eq!(src.manifest, manifest);
        assert_eq!(src.data_begin, 24 + manifest.len() as u64 + 256);
    }

    #[test]
    fn raw_le_v2() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = b"le-manifest";
        let blob = build_payload(2, manifest, 128, false, false);
        let p = write_tmp(&dir, "rawle.bin", &blob);
        let src = open(&p).unwrap();
        assert_eq!(src.header.version, 2);
        assert!(!src.header.big_endian);
        assert_eq!(src.manifest, manifest);
        assert_eq!(src.data_begin, 24 + manifest.len() as u64 + 128);
    }

    #[test]
    fn raw_v1_20byte() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = b"v1-manifest";
        let blob = build_payload(1, manifest, 0, true, true);
        let p = write_tmp(&dir, "v1.bin", &blob);
        let src = open(&p).unwrap();
        assert_eq!(src.header.version, 1);
        assert_eq!(src.header.header_len, 20);
        assert_eq!(src.header.metadata_signature_size, 0);
        assert_eq!(src.manifest, manifest);
        assert_eq!(src.data_begin, 20 + manifest.len() as u64);
    }

    fn build_ota_zip(dir: &tempfile::TempDir, payload: &[u8], payload_method: zip::CompressionMethod) -> std::path::PathBuf {
        let p = dir.path().join("ota.zip");
        let f = File::create(&p).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        let deflated = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zw.start_file("sibling.txt", deflated).unwrap();
        zw.write_all(b"some deflated sibling content that compresses well well well").unwrap();
        zw.start_file("payload.bin", zip::write::SimpleFileOptions::default().compression_method(payload_method)).unwrap();
        zw.write_all(payload).unwrap();
        zw.finish().unwrap();
        p
    }

    #[test]
    fn ota_zip_stored_payload() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = b"zip-manifest-payload";
        let payload = build_payload(2, manifest, 64, true, false);
        let p = build_ota_zip(&dir, &payload, zip::CompressionMethod::Stored);
        let src = open(&p).unwrap();
        assert_eq!(src.manifest, manifest);
        assert!(src.payload_offset > 0);
        assert_eq!(src.data_begin, src.payload_offset + 24 + manifest.len() as u64 + 64);
        let mut blob = vec![0u8; b"DATA_BLOB_PAYLOAD".len()];
        read_exact_at(&src.file, &mut blob, src.data_begin).unwrap();
        assert_eq!(blob, b"DATA_BLOB_PAYLOAD");
    }

    #[test]
    fn ota_zip_deflated_payload_unsupported() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = b"zip-manifest-deflated";
        let payload = build_payload(2, manifest, 0, true, false);
        let p = build_ota_zip(&dir, &payload, zip::CompressionMethod::Deflated);
        match open(&p) {
            Err(DnaError::Unsupported(msg)) => assert!(msg.contains("payload.bin is compressed")),
            other => panic!("expected unsupported error, got {:?}", other.map(|_| "ok")),
        }
    }

    #[test]
    fn ota_zip_missing_payload() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("missing.zip");
        let f = File::create(&p).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zw.start_file("not_payload.bin", opts).unwrap();
        zw.write_all(b"nope").unwrap();
        zw.finish().unwrap();
        match open(&p) {
            Err(DnaError::Format(msg)) => assert!(msg.contains("payload.bin not found in zip")),
            other => panic!("expected format error, got {:?}", other.map(|_| "ok")),
        }
    }
}
