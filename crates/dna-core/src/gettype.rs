//! File type detection, ported from magiskboot `check_fmt`.

use std::io::Read;
use std::path::Path;

use crate::{DnaError, Result};

fn starts_with(buf: &[u8], pat: &[u8]) -> bool {
    buf.len() >= pat.len() && &buf[..pat.len()] == pat
}

fn at(buf: &[u8], offset: usize, pat: &[u8]) -> bool {
    buf.len() >= offset + pat.len() && &buf[offset..offset + pat.len()] == pat
}

pub fn detect_bytes(buf: &[u8]) -> &'static str {
    // CHROMEOS is not in fmt2name in the original, so it prints "raw".
    if starts_with(buf, b"CHROMEOS") {
        return "raw";
    }
    if starts_with(buf, b"ANDROID!") {
        return "boot";
    }
    if starts_with(buf, b"VNDRBOOT") {
        return "vendor_boot";
    }
    if starts_with(buf, &[0x1f, 0x8b]) || starts_with(buf, &[0x1f, 0x9e]) {
        return "gzip";
    }
    if starts_with(buf, &[0x89, b'L', b'Z', b'O']) {
        return "lzop";
    }
    if starts_with(buf, &[0xfd, b'7', b'z', b'X', b'Z']) {
        return "xz";
    }
    if buf.len() >= 13
        && buf[0] == 0x5d
        && buf[1] == 0x00
        && buf[2] == 0x00
        && (buf[12] == 0xff || buf[12] == 0x00)
    {
        return "lzma";
    }
    if starts_with(buf, b"BZh") {
        return "bzip2";
    }
    if starts_with(buf, &[0x03, 0x21, 0x4c, 0x18])
        || starts_with(buf, &[0x04, 0x22, 0x4d, 0x18])
    {
        return "lz4";
    }
    if starts_with(buf, &[0x02, 0x21, 0x4c, 0x18]) {
        return "lz4_legacy";
    }
    if starts_with(buf, &[0x28, 0xb5, 0x2f, 0xfd]) {
        return "zstd";
    }
    // MTK is not named in the original, so it prints "raw".
    if starts_with(buf, &[0x88, 0x16, 0x88, 0x58]) {
        return "raw";
    }
    if starts_with(buf, &[0xd0, 0x0d, 0xfe, 0xed]) {
        return "dtb";
    }
    // DHTB is not named in the original, so it prints "raw".
    if starts_with(buf, b"DHTB\x01\x00\x00\x00") {
        return "raw";
    }
    if at(buf, 1080, &[0x53, 0xef]) {
        return "ext";
    }
    if at(buf, 1024, &[0xe2, 0xe1, 0xf5, 0xe0]) {
        return "erofs";
    }
    if at(buf, 1024, &[0x10, 0x20, 0xf5, 0xf2]) {
        return "f2fs";
    }
    if starts_with(buf, &[0x3a, 0xff, 0x26, 0xed]) {
        return "sparse";
    }
    if starts_with(buf, b"AVB0") {
        return "avb";
    }
    if starts_with(buf, &[0xd7, 0xb7, 0xab, 0x1e]) {
        return "dtbo";
    }
    if at(buf, 4096, b"gDla") {
        return "super";
    }
    if buf.len() >= 0x28 && &buf[0x24..0x28] == [0x18, 0x28, 0x6f, 0x01] {
        return "zimage";
    }
    "raw"
}

pub fn gettype(path: &Path) -> Result<&'static str> {
    let mut file = std::fs::File::open(path).map_err(DnaError::from)?;
    let mut buf = vec![0u8; 8192];
    let n = file.read(&mut buf)?;
    buf.truncate(n);
    Ok(detect_bytes(&buf))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buf_at(size: usize, offset: usize, pat: &[u8]) -> Vec<u8> {
        let mut v = vec![0u8; size];
        v[offset..offset + pat.len()].copy_from_slice(pat);
        v
    }

    fn buf(pat: &[u8]) -> Vec<u8> {
        pat.to_vec()
    }

    #[test]
    fn boot() {
        assert_eq!(detect_bytes(&buf(b"ANDROID!rest")), "boot");
    }

    #[test]
    fn vendor_boot() {
        assert_eq!(detect_bytes(&buf(b"VNDRBOOTrest")), "vendor_boot");
    }

    #[test]
    fn gzip() {
        assert_eq!(detect_bytes(&[0x1f, 0x8b, 0]), "gzip");
        assert_eq!(detect_bytes(&[0x1f, 0x9e, 0]), "gzip");
    }

    #[test]
    fn xz() {
        assert_eq!(detect_bytes(&buf(b"\xfd7zXZ\x00")), "xz");
    }

    #[test]
    fn lzma() {
        let mut v = vec![0u8; 13];
        v[0] = 0x5d;
        v[12] = 0xff;
        assert_eq!(detect_bytes(&v), "lzma");
        v[12] = 0x00;
        assert_eq!(detect_bytes(&v), "lzma");
        v[12] = 0x01;
        assert_eq!(detect_bytes(&v), "raw");
    }

    #[test]
    fn bzip2() {
        assert_eq!(detect_bytes(&buf(b"BZh9")), "bzip2");
    }

    #[test]
    fn lz4() {
        assert_eq!(detect_bytes(&[0x03, 0x21, 0x4c, 0x18]), "lz4");
        assert_eq!(detect_bytes(&[0x04, 0x22, 0x4d, 0x18]), "lz4");
    }

    #[test]
    fn lz4_legacy() {
        assert_eq!(detect_bytes(&[0x02, 0x21, 0x4c, 0x18]), "lz4_legacy");
    }

    #[test]
    fn zstd() {
        assert_eq!(detect_bytes(&[0x28, 0xb5, 0x2f, 0xfd]), "zstd");
    }

    #[test]
    fn dtb() {
        assert_eq!(detect_bytes(&[0xd0, 0x0d, 0xfe, 0xed]), "dtb");
    }

    #[test]
    fn ext_at_1080() {
        assert_eq!(detect_bytes(&buf_at(2048, 1080, &[0x53, 0xef])), "ext");
    }

    #[test]
    fn erofs_at_1024() {
        assert_eq!(
            detect_bytes(&buf_at(2048, 1024, &[0xe2, 0xe1, 0xf5, 0xe0])),
            "erofs"
        );
    }

    #[test]
    fn f2fs_at_1024() {
        assert_eq!(
            detect_bytes(&buf_at(2048, 1024, &[0x10, 0x20, 0xf5, 0xf2])),
            "f2fs"
        );
    }

    #[test]
    fn sparse() {
        assert_eq!(detect_bytes(&[0x3a, 0xff, 0x26, 0xed]), "sparse");
    }

    #[test]
    fn avb() {
        assert_eq!(detect_bytes(&buf(b"AVB0")), "avb");
    }

    #[test]
    fn dtbo() {
        assert_eq!(detect_bytes(&[0xd7, 0xb7, 0xab, 0x1e]), "dtbo");
    }

    #[test]
    fn super_at_4096() {
        assert_eq!(detect_bytes(&buf_at(8192, 4096, b"gDla")), "super");
    }

    #[test]
    fn zimage_at_0x24() {
        assert_eq!(
            detect_bytes(&buf_at(0x28, 0x24, &[0x18, 0x28, 0x6f, 0x01])),
            "zimage"
        );
    }

    #[test]
    fn raw() {
        assert_eq!(detect_bytes(b"hello world"), "raw");
        assert_eq!(detect_bytes(b""), "raw");
        assert_eq!(detect_bytes(&buf(b"CHROMEOS")), "raw");
    }

    #[test]
    fn too_short_for_offsets() {
        assert_eq!(detect_bytes(&vec![0u8; 1024]), "raw");
        assert_eq!(detect_bytes(&buf_at(1081, 1080, &[0x53])), "raw");
    }
}
