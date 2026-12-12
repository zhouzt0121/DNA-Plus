// OTA `payload.bin` / Android `payload.bin` generation.
//
// Format implemented (existing parser / AOSP `payload_dumper` compatible):
// - Header: magic `CrAU`, BE u64 file-format version `2`,
//   BE u64 manifest size, BE u32 manifest-signature size (`0`).
// - Manifest: protobuf `PayloadManifest` { block_size=1,
//   partitions=2, max_payload_size=4 } (`minor_version` omitted = full OTA).
// - `PartitionUpdate`: { partition_name=1, new_partition_info=3
//   { size=1, sha256=2 }, operations=5 }.
// - `InstallOperation`: single `REPLACE` (type=0) per partition,
//   `dst_extents=2` { start_block=1, num_blocks=2 }, `data_offset=3`,
//   `data_length=4`, `data_sha256_hash=7`. Offsets are relative to the
//   first data blob after header+manifest+signature.
// - Data blobs: raw partition bytes concatenated in manifest order.
//   `data_length` is the exact file size; `num_blocks` is rounded up.
//
// Unresolved / intentionally unsupported (documented, not guessed silently):
// - No manifest signature (size 0); verifiers requiring a signature will
//   reject the package at install time, dumpers accept it.
// - No delta operations (`BSDIFF`, `SOURCE_COPY`, `SOURCE_BSDIFF`,
//   `REPLACE_XZ`, `REPLACE_BROTLI`), no dynamic-partition metadata,
//   no security patch level. Generation is full-image only.
// - This file is included by the CLI via `include!`, so it must not use
//   inner doc comments (`//!`); plain `//` comments are used above.

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct PartitionInput {
    pub name: String,
    pub path: PathBuf,
}

impl PartitionInput {
    pub fn new(name: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        Self { name: name.into(), path: path.into() }
    }
}

// ---------- SHA-256 (self-contained, no extra dependency) ----------

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

struct Sha256 {
    h: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            h: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19],
            buf: [0u8; 64],
            buf_len: 0,
            total: 0,
        }
    }

    fn compress(h: &mut [u32; 8], block: &[u8]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([block[i * 4], block[i * 4 + 1], block[i * 4 + 2], block[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(SHA256_K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g; g = f; f = e; e = d.wrapping_add(t1);
            d = c; c = b; b = a; a = t1.wrapping_add(t2);
        }
        for (i, v) in [a, b, c, d, e, f, g, hh].iter().enumerate() {
            h[i] = h[i].wrapping_add(*v);
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            let take = need.min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                Self::compress(&mut self.h, &block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            Self::compress(&mut self.h, &data[..64]);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buf_len != 56 {
            self.update(&[0]);
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        Self::compress(&mut self.h, &block);
        let mut out = [0u8; 32];
        for i in 0..8 {
            out[i * 4..i * 4 + 4].copy_from_slice(&self.h[i].to_be_bytes());
        }
        out
    }
}

fn sha256_of_file(path: &Path) -> io::Result<[u8; 32]> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 { break; }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize())
}

// ---------- protobuf encoding ----------

fn pb_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 { b |= 0x80; }
        out.push(b);
        if v == 0 { break; }
    }
}

fn pb_tag(out: &mut Vec<u8>, field: u32, wire: u32) {
    pb_varint(out, ((field as u64) << 3) | wire as u64);
}

fn pb_u64(out: &mut Vec<u8>, field: u32, v: u64) {
    if v != 0 {
        pb_tag(out, field, 0);
        pb_varint(out, v);
    }
}

fn pb_bytes(out: &mut Vec<u8>, field: u32, data: &[u8]) {
    pb_tag(out, field, 2);
    pb_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}

struct PartMeta {
    name: String,
    size: u64,
    hash: [u8; 32],
    data_offset: u64,
}

fn encode_extent(start_block: u64, num_blocks: u64) -> Vec<u8> {
    let mut v = Vec::new();
    pb_u64(&mut v, 1, start_block);
    pb_u64(&mut v, 2, num_blocks);
    v
}

fn encode_operation(p: &PartMeta, block_size: u32) -> Vec<u8> {
    let mut op = Vec::new();
    pb_tag(&mut op, 1, 0);
    pb_varint(&mut op, 0);
    if p.size > 0 {
        let num_blocks = (p.size + block_size as u64 - 1) / block_size as u64;
        pb_bytes(&mut op, 2, &encode_extent(0, num_blocks));
        pb_u64(&mut op, 3, p.data_offset);
        pb_u64(&mut op, 4, p.size);
        pb_bytes(&mut op, 7, &p.hash);
    }
    op
}

fn encode_partition(p: &PartMeta, block_size: u32) -> Vec<u8> {
    let mut part = Vec::new();
    pb_bytes(&mut part, 1, p.name.as_bytes());
    let mut info = Vec::new();
    pb_u64(&mut info, 1, p.size);
    pb_bytes(&mut info, 2, &p.hash);
    pb_bytes(&mut part, 3, &info);
    if p.size > 0 {
        pb_bytes(&mut part, 5, &encode_operation(p, block_size));
    }
    part
}

fn encode_manifest(parts: &[PartMeta], block_size: u32, total_data: u64) -> Vec<u8> {
    let mut m = Vec::new();
    pb_u64(&mut m, 1, block_size as u64);
    for p in parts {
        pb_bytes(&mut m, 2, &encode_partition(p, block_size));
    }
    pb_u64(&mut m, 4, total_data);
    m
}

// ---------- public API ----------

/// Generate a full-OTA `payload.bin` from partition images.
///
/// `partitions` order is preserved in the manifest and data section.
pub fn pack_payload(partitions: &[PartitionInput], out: &Path, block_size: u32) -> io::Result<()> {
    if block_size == 0 || (block_size & (block_size - 1)) != 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput,
            "block size must be a non-zero power of two"));
    }
    if partitions.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "no partitions given"));
    }
    let mut seen: Vec<&str> = Vec::new();
    let mut metas: Vec<PartMeta> = Vec::with_capacity(partitions.len());
    let mut offset: u64 = 0;
    for p in partitions {
        if p.name.is_empty() || p.name.contains('\0') {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid partition name"));
        }
        if seen.contains(&p.name.as_str()) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput,
                format!("duplicate partition name: {}", p.name)));
        }
        seen.push(&p.name);
        let size = std::fs::metadata(&p.path)?.len();
        let hash = sha256_of_file(&p.path)?;
        metas.push(PartMeta { name: p.name.clone(), size, hash, data_offset: offset });
        offset = offset.checked_add(size)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "payload too large"))?;
    }
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let manifest = encode_manifest(&metas, block_size, offset);
    let mut file = File::create(out)?;
    file.write_all(b"CrAU")?;
    file.write_all(&2u64.to_be_bytes())?;
    file.write_all(&(manifest.len() as u64).to_be_bytes())?;
    file.write_all(&0u32.to_be_bytes())?;
    file.write_all(&manifest)?;
    let mut buf = [0u8; 65536];
    for (p, meta) in partitions.iter().zip(metas.iter()) {
        if meta.size == 0 { continue; }
        let mut f = File::open(&p.path)?;
        let mut remaining = meta.size;
        while remaining > 0 {
            let want = remaining.min(buf.len() as u64) as usize;
            let n = f.read(&mut buf[..want])?;
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof,
                    format!("partition {} shrank during packing", p.name)));
            }
            file.write_all(&buf[..n])?;
            remaining -= n as u64;
        }
    }
    file.flush()?;
    Ok(())
}

/// Convenience wrapper: `(partition_name, image_path)` pairs, block size 4096.
pub fn pack_payload_default(partitions: &[(String, PathBuf)], out: &Path) -> io::Result<()> {
    let inputs: Vec<PartitionInput> = partitions.iter()
        .map(|(n, p)| PartitionInput::new(n.clone(), p.clone())).collect();
    pack_payload(&inputs, out, 4096)
}

// Backwards-compatible aliases used by earlier revisions / callers.
pub fn pack_pld(partitions: &[PartitionInput], out: &Path, block_size: u32) -> io::Result<()> {
    pack_payload(partitions, out, block_size)
}

pub fn pack_pld_default(partitions: &[(String, PathBuf)], out: &Path) -> io::Result<()> {
    pack_payload_default(partitions, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{:02x}", x)).collect()
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("dna-payloadpack-{}-{}-{}", tag, std::process::id(), nanos));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn read_varint(data: &[u8], pos: &mut usize) -> u64 {
        let mut v: u64 = 0;
        let mut shift = 0;
        loop {
            let b = data[*pos];
            *pos += 1;
            v |= ((b & 0x7f) as u64) << shift;
            if b & 0x80 == 0 { break; }
            shift += 7;
        }
        v
    }

    fn fields(data: &[u8]) -> Vec<(u32, u32, u64, Vec<u8>)> {
        let mut out = Vec::new();
        let mut pos = 0;
        while pos < data.len() {
            let tag = read_varint(data, &mut pos);
            let (field, wire) = ((tag >> 3) as u32, (tag & 7) as u32);
            if wire == 0 {
                let v = read_varint(data, &mut pos);
                out.push((field, wire, v, Vec::new()));
            } else if wire == 2 {
                let len = read_varint(data, &mut pos) as usize;
                out.push((field, wire, len as u64, data[pos..pos + len].to_vec()));
                pos += len;
            } else {
                panic!("unexpected wire type {}", wire);
            }
        }
        out
    }

    #[test]
    fn sha256_known_vector() {
        let mut h = Sha256::new();
        h.update(b"abc");
        assert_eq!(hex(&h.finalize()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let mut h = Sha256::new();
        h.update(&[] as &[u8]);
        assert_eq!(hex(&h.finalize()),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    }

    #[test]
    fn roundtrip_replace_payload() {
        let dir = temp_dir("rt");
        let boot_data: Vec<u8> = (0..10000u32).map(|i| (i % 251) as u8).collect();
        let vendor_data: Vec<u8> = vec![0x5au8; 4096];
        let boot = dir.join("boot.img");
        let vendor = dir.join("vendor.img");
        let empty = dir.join("empty.img");
        std::fs::write(&boot, &boot_data).unwrap();
        std::fs::write(&vendor, &vendor_data).unwrap();
        std::fs::write(&empty, b"").unwrap();
        let out = dir.join("payload.bin");
        pack_payload(&[
            PartitionInput::new("boot", &boot),
            PartitionInput::new("vendor", &vendor),
            PartitionInput::new("empty", &empty),
        ], &out, 4096).unwrap();

        let bytes = std::fs::read(&out).unwrap();
        assert_eq!(&bytes[0..4], b"CrAU");
        assert_eq!(u64::from_be_bytes(bytes[4..12].try_into().unwrap()), 2);
        let mlen = u64::from_be_bytes(bytes[12..20].try_into().unwrap()) as usize;
        assert_eq!(u32::from_be_bytes(bytes[20..24].try_into().unwrap()), 0);
        let manifest = &bytes[24..24 + mlen];
        let data_start = 24 + mlen;
        let expected: Vec<(&str, &[u8])> = vec![
            ("boot", &boot_data), ("vendor", &vendor_data), ("empty", &[]),
        ];
        let mut idx = 0;
        for (f, _, _, v) in fields(manifest) {
            if f != 2 { continue; }
            let (name, size, off, len) = {
                let mut name = String::new();
                let mut size = 0u64;
                let (mut off, mut len) = (0u64, 0u64);
                for (pf, _, pv, pbytes) in fields(&v) {
                    match pf {
                        1 => name = String::from_utf8(pbytes).unwrap(),
                        3 => for (xf, _, xv, _) in fields(&pbytes) { if xf == 1 { size = xv; } },
                        5 => for (of, _, ov, _) in fields(&pbytes) {
                            if of == 3 { off = ov; }
                            if of == 4 { len = ov; }
                        },
                        _ => {}
                    }
                }
                (name, size, off, len)
            };
            let (ename, edata) = expected[idx];
            idx += 1;
            assert_eq!(name, ename);
            assert_eq!(size, edata.len() as u64);
            assert_eq!(len, edata.len() as u64);
            let blob = &bytes[data_start + off as usize..data_start + off as usize + len as usize];
            assert_eq!(blob, edata);
        }
        assert_eq!(idx, expected.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_bad_args() {
        let dir = temp_dir("bad");
        let f = dir.join("a.img");
        std::fs::write(&f, b"x").unwrap();
        assert!(pack_payload(&[PartitionInput::new("a", &f)], &dir.join("o.bin"), 0).is_err());
        assert!(pack_payload(&[
            PartitionInput::new("a", &f), PartitionInput::new("a", &f),
        ], &dir.join("o.bin"), 4096).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
