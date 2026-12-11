use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::compress::{compress, detect, Format};
use crate::cpio::Cpio;
use crate::error::{DnaError, Result};

use super::BootImg;

const HEADER_FILE: &str = "header";
const KERNEL_FILE: &str = "kernel";
const KER_DTB_FILE: &str = "kernel_dtb";
const RAMDISK_FILE: &str = "ramdisk.cpio";
const SECOND_FILE: &str = "second";
const EXTRA_FILE: &str = "extra";
const RECV_DTBO_FILE: &str = "recovery_dtbo";
const DTB_FILE: &str = "dtb";
const BOOTCONFIG_FILE: &str = "bootconfig";
const VND_RAMDISK_DIR: &str = "vendor_ramdisk";
const MTK_HDR_SIZE: usize = 512;
const AVB_FOOTER_SIZE: usize = 64;
const AMONET_MICROLOADER_SZ: usize = 512;

fn is_compressed(fmt: Option<Format>) -> bool {
    matches!(
        fmt,
        Some(
            Format::Gzip
                | Format::Zopfli
                | Format::Xz
                | Format::Lzma
                | Format::Bzip2
                | Format::Lz4
                | Format::Lz4Legacy
                | Format::Lz4Lg
                | Format::Zstd
                | Format::Lzop
        )
    )
}

fn is_any_compressed(data: &[u8]) -> bool {
    is_compressed(detect(data))
}

fn check_fmt_lg(buf: &[u8]) -> Option<Format> {
    let fmt = detect(buf);
    if fmt == Some(Format::Lz4Legacy) {
        let mut off: usize = 4;
        while off + 4 <= buf.len() {
            let block_sz =
                u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]) as usize;
            off += 4;
            if block_sz > buf.len() - off {
                return Some(Format::Lz4Lg);
            }
            off += block_sz;
        }
    }
    fmt
}

fn align_up(v: usize, align: usize) -> usize {
    if align <= 1 {
        return v;
    }
    (v + align - 1) / align * align
}

/// `file_align_with(page_size)`: pad relative to the header offset.
fn file_align(out: &mut Vec<u8>, header_off: usize, page_size: u32) {
    let page = if page_size == 0 { 2048 } else { page_size as usize };
    if out.len() < header_off {
        return;
    }
    let rel = out.len() - header_off;
    let target = align_up(rel, page);
    if target > rel {
        out.resize(out.len() + (target - rel), 0);
    }
}

fn file_align_abs(out: &mut Vec<u8>, header_off: usize, page_size: usize) {
    file_align(out, header_off, page_size as u32);
}

fn vendor_entry_name(entry: &[u8]) -> String {
    if entry.len() < 44 {
        return String::new();
    }
    let raw = &entry[12..44];
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).into_owned()
}

fn put_u32_le(out: &mut [u8], off: usize, v: u32) {
    if off + 4 <= out.len() {
        out[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
}

fn put_u64_be(out: &mut [u8], off: usize, v: u64) {
    if off + 8 <= out.len() {
        out[off..off + 8].copy_from_slice(&v.to_be_bytes());
    }
}

// ----- minimal SHA-1 (sha1 crate is not an approved dependency) -----
fn sha1(data_parts: &[&[u8]]) -> [u8; 20] {
    let mut total: usize = data_parts.iter().map(|p| p.len()).sum();
    let bit_len = (total as u64).wrapping_mul(8);
    // padded length
    let mut msg: Vec<u8> = Vec::with_capacity(total + 72);
    for p in data_parts {
        msg.extend_from_slice(p);
    }
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    total = msg.len();
    let _ = total;

    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut w = [0u32; 80];
    for chunk in msg.chunks_exact(64) {
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for i in 0..80 {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let tmp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(w[i]);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = tmp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

fn segment<'a>(out: &'a [u8], off: usize, size: usize) -> &'a [u8] {
    if off >= out.len() {
        return &[];
    }
    let end = off.saturating_add(size).min(out.len());
    if end < off {
        return &[];
    }
    &out[off..end]
}

pub fn repack_boot(
    src_img: &Path,
    out_img: &Path,
    skip_comp: bool,
    in_dir: Option<&Path>,
) -> Result<()> {
    let in_base: PathBuf = match in_dir {
        Some(d) if !d.as_os_str().is_empty() => {
            eprintln!("Input directory: [{}]", d.display());
            d.to_path_buf()
        }
        _ => PathBuf::from("."),
    };
    let in_path = |f: &str| in_base.join(f);

    // archive ramdisk/ -> ramdisk.cpio (force_root)
    let ramdisk_dir = in_path("ramdisk");
    let ramdisk_cpio = in_path(RAMDISK_FILE);
    if ramdisk_dir.is_dir() {
        let mut cp = Cpio::load_dir(&ramdisk_dir)?;
        cp.force_root = true;
        cp.dump(&ramdisk_cpio)?;
    }

    // archive vendor_ramdisk/<dir> -> <dir>.cpio (force_root)
    let vnd_dir = in_path(VND_RAMDISK_DIR);
    if vnd_dir.is_dir() {
        let mut names: Vec<String> = Vec::new();
        if let Ok(rd) = fs::read_dir(&vnd_dir) {
            for ent in rd.flatten() {
                names.push(ent.file_name().to_string_lossy().into_owned());
            }
        }
        names.sort();
        for name in names {
            if name.starts_with('.') {
                continue;
            }
            let dir_path = vnd_dir.join(&name);
            if !dir_path.is_dir() {
                continue;
            }
            let cpio_path = vnd_dir.join(format!("{}.cpio", name));
            let mut cp = Cpio::load_dir(&dir_path)?;
            cp.force_root = true;
            cp.dump(&cpio_path)?;
        }
    }

    let boot = BootImg::open(src_img)?;
    eprintln!("Repack to boot image: [{}]", out_img.display());

    let page_size = boot.hdr.page_size();

    let mut hdr = boot.hdr.clone_hdr();
    hdr.set_kernel_size(0);
    hdr.set_ramdisk_size(0);
    hdr.set_second_size(0);
    hdr.set_dtb_size(0);
    hdr.set_bootconfig_size(0);
    hdr.set_vendor_ramdisk_table_size(0);
    hdr.set_vendor_ramdisk_table_entry_num(0);
    // vendor_ramdisk_table_entry_size is set from the rebuilt table below
    // (108 for v4); keep the cloned value until then.

    let header_file = in_path(HEADER_FILE);
    if header_file.exists() {
        // `dump_hdr_file` writes cmdline+extra_cmdline concatenated, and
        // `load_hdr_file` puts a <=512-byte value entirely into cmdline,
        // clearing extra_cmdline. That loses the original split (and
        // breaks byte-identical round-trips for v3/v4 images whose
        // extra_cmdline is non-empty). If the loaded full cmdline is
        // unchanged, restore the original cmdline/extra split.
        let orig_cmdline = hdr.cmdline();
        let orig_extra_cmdline = hdr.extra_cmdline();
        hdr.load_hdr_file(&header_file)?;
        if hdr.full_cmdline() == format!("{}{}", orig_cmdline, orig_extra_cmdline) {
            hdr.set_cmdline(&orig_cmdline);
            hdr.set_extra_cmdline(&orig_extra_cmdline);
        }
    }

    let mut out: Vec<u8> = Vec::new();

    // pre-header (DHTB zeroed, Blob/NookHD/Acclaim copied from source)
    let pre_len = boot.pre_header_len;
    if boot.flags.dhtb {
        let n = if pre_len > 0 { pre_len } else { 512 };
        out.resize(n, 0);
    } else if pre_len > 0 && pre_len <= boot.data.len() {
        out.extend_from_slice(&boot.data[..pre_len]);
    }

    let off_header = out.len();
    // header placeholder: original header space
    {
        let space = hdr.hdr_space();
        let start = boot.header_offset;
        if start + space <= boot.data.len() && space > 0 {
            out.extend_from_slice(&boot.data[start..start + space]);
        } else {
            let mut b = hdr.to_bytes();
            b.resize(space, 0);
            out.extend_from_slice(&b);
        }
    }

    // ---- kernel ----
    let off_kernel = out.len();
    if boot.flags.mtk_kernel {
        let raw = &boot.kernel_raw_range;
        let mtk_hdr = segment(&boot.data, raw.start, MTK_HDR_SIZE);
        if raw.end.saturating_sub(raw.start) >= MTK_HDR_SIZE
            && mtk_hdr.len() == MTK_HDR_SIZE
        {
            out.extend_from_slice(mtk_hdr);
        } else {
            out.resize(out.len() + MTK_HDR_SIZE, 0);
        }
    }
    if boot.flags.zimage_kernel && boot.z_hdr_sz > 0 {
        let raw = &boot.kernel_raw_range;
        let n = boot.z_hdr_sz.min(raw.end.saturating_sub(raw.start));
        if n > 0 {
            out.extend_from_slice(segment(&boot.data, raw.start, n));
        }
    }

    let orig_kernel_size = boot.hdr.kernel_size() as usize;
    let kernel_file = in_path(KERNEL_FILE);
    if kernel_file.exists() {
        let data = fs::read(&kernel_file)?;
        let mut written: usize;
        if !skip_comp && !is_any_compressed(&data) && is_compressed(boot.k_fmt) {
            let fmt = if boot.flags.zimage_kernel && boot.k_fmt == Some(Format::Gzip) {
                Format::Zopfli
            } else {
                boot.k_fmt.unwrap()
            };
            let comp = compress(fmt, &data)?;
            if boot.flags.zimage_kernel {
                if comp.len() > orig_kernel_size {
                    eprintln!("! Recompressed kernel is too large, using original kernel");
                    out.extend_from_slice(boot.kernel());
                    written = orig_kernel_size;
                } else {
                    out.extend_from_slice(&comp);
                    written = comp.len();
                    if !skip_comp {
                        // pad + tail u32 original size, as in the C
                        let tail_sz = (data.len() as u32).to_le_bytes();
                        if orig_kernel_size >= written + 4 {
                            let pad = orig_kernel_size - written - 4;
                            out.resize(out.len() + pad, 0);
                            out.extend_from_slice(&tail_sz);
                        }
                        written = orig_kernel_size;
                    }
                }
            } else {
                out.extend_from_slice(&comp);
                written = comp.len();
            }
        } else {
            out.extend_from_slice(&data);
            written = data.len();
        }
        if boot.flags.zimage_kernel {
            written = orig_kernel_size;
        }
        hdr.set_kernel_size(written as u32);
    } else if orig_kernel_size != 0 {
        out.extend_from_slice(boot.kernel());
        hdr.set_kernel_size(orig_kernel_size as u32);
    }
    if boot.flags.zimage_kernel {
        let ksz = hdr.kernel_size() + boot.z_hdr_sz as u32;
        hdr.set_kernel_size(ksz);
        let tail = &boot.z_tail_range;
        if tail.end > tail.start && tail.end <= boot.data.len() {
            let t = boot.data[tail.start..tail.end].to_vec();
            out.extend_from_slice(&t);
            let ksz = hdr.kernel_size() + t.len() as u32;
            hdr.set_kernel_size(ksz);
        }
    }

    // kernel dtb
    let ker_dtb_file = in_path(KER_DTB_FILE);
    if ker_dtb_file.exists() {
        let data = fs::read(&ker_dtb_file)?;
        out.extend_from_slice(&data);
        let ksz = hdr.kernel_size() + data.len() as u32;
        hdr.set_kernel_size(ksz);
    }
    file_align(&mut out, off_header, page_size);

    // ---- ramdisk ----
    let off_ramdisk = out.len();
    if boot.flags.mtk_ramdisk {
        let raw = &boot.ramdisk_raw_range;
        let mtk_hdr = segment(&boot.data, raw.start, MTK_HDR_SIZE);
        if raw.end.saturating_sub(raw.start) >= MTK_HDR_SIZE
            && mtk_hdr.len() == MTK_HDR_SIZE
        {
            out.extend_from_slice(mtk_hdr);
        } else {
            out.resize(out.len() + MTK_HDR_SIZE, 0);
        }
    }

    let mut ramdisk_table_bytes: Vec<u8> = Vec::new();
    if boot.hdr.vendor_ramdisk_table_size() > 0 {
        // AOSP mkbootimg (vendor_boot v4): ramdisks are concatenated with
        // no inter-entry padding; each table entry's ramdisk_offset is the
        // running sum of the (recompressed) sizes of the preceding entries
        // and ramdisk_size in the header is the total blob length. The blob
        // as a whole is then page-aligned before the DTB, the DTB is
        // page-aligned before the table, and the table is page-aligned
        // before bootconfig. Table size/entry count/entry size in the
        // header describe the raw (unpadded) table.
        let table = boot.vendor_ramdisk_table().to_vec();
        let entry_size = {
            let s = boot.hdr.vendor_ramdisk_table_entry_size() as usize;
            if s == 0 {
                108
            } else {
                s
            }
        };
        let num = boot.hdr.vendor_ramdisk_table_entry_num() as usize;
        let ramdisk = boot.ramdisk().to_vec();
        let mut ramdisk_offset: u32 = 0;
        let mut written_entries: u32 = 0;
        for i in 0..num {
            let start = i * entry_size;
            if start + entry_size > table.len() {
                break;
            }
            let entry = &table[start..start + entry_size];
            if entry.len() < 8 {
                break;
            }
            let orig_size = u32::from_le_bytes([entry[0], entry[1], entry[2], entry[3]]) as usize;
            let orig_off = u32::from_le_bytes([entry[4], entry[5], entry[6], entry[7]]) as usize;
            let name = vendor_entry_name(entry);
            let file_name = if name.is_empty() {
                RAMDISK_FILE.to_string()
            } else {
                format!("{}.cpio", name)
            };
            let path = vnd_dir.join(&file_name);
            let data = fs::read(&path).map_err(|e| {
                DnaError::format(format!("vendor ramdisk {}: {}", path.display(), e))
            })?;
            let orig_slice: &[u8] = if orig_off < ramdisk.len() {
                let end = orig_off.saturating_add(orig_size).min(ramdisk.len());
                &ramdisk[orig_off..end]
            } else {
                &[]
            };
            // Per-entry fidelity: recompress with exactly the format that
            // was detected (and stored in BootImg during unpack/parse) for
            // this entry of the original image.
            let fmt = check_fmt_lg(orig_slice);
            let written_data: Vec<u8> =
                if !skip_comp && !is_any_compressed(&data) && is_compressed(fmt) {
                    compress(fmt.unwrap(), &data)?
                } else {
                    data
                };
            let new_size = written_data.len() as u32;
            out.extend_from_slice(&written_data);
            let mut new_entry = entry.to_vec();
            if new_entry.len() >= 8 {
                new_entry[0..4].copy_from_slice(&new_size.to_le_bytes());
                new_entry[4..8].copy_from_slice(&ramdisk_offset.to_le_bytes());
            }
            ramdisk_table_bytes.extend_from_slice(&new_entry);
            ramdisk_offset += new_size;
            written_entries += 1;
        }
        hdr.set_ramdisk_size(ramdisk_offset);
        hdr.set_vendor_ramdisk_table_size(ramdisk_table_bytes.len() as u32);
        hdr.set_vendor_ramdisk_table_entry_num(written_entries);
        hdr.set_vendor_ramdisk_table_entry_size(entry_size as u32);
        file_align(&mut out, off_header, page_size);
    } else if ramdisk_cpio.exists() {
        let data = fs::read(&ramdisk_cpio)?;
        // Fidelity (boot v3/v4 and legacy alike): recompress with the same
        // format detected on the original ramdisk during unpack/parse
        // (boot.r_fmt: gzip / lz4_legacy / lz4_lg / lz4 frame / xz / lzma /
        // zstd / bzip2). Do not force a different format for v4.
        let r_fmt = boot.r_fmt;
        let written_data: Vec<u8> =
            if !skip_comp && !is_any_compressed(&data) && is_compressed(r_fmt) {
                compress(r_fmt.unwrap(), &data)?
            } else {
                data
            };
        hdr.set_ramdisk_size(written_data.len() as u32);
        out.extend_from_slice(&written_data);
        file_align(&mut out, off_header, page_size);
    }

    // ---- second ----
    let off_second = out.len();
    let second_file = in_path(SECOND_FILE);
    if second_file.exists() {
        let data = fs::read(&second_file)?;
        hdr.set_second_size(data.len() as u32);
        out.extend_from_slice(&data);
        file_align(&mut out, off_header, page_size);
    }

    // ---- extra ----
    let off_extra = out.len();
    let extra_file = in_path(EXTRA_FILE);
    if extra_file.exists() {
        let data = fs::read(&extra_file)?;
        let written_data: Vec<u8> =
            if !skip_comp && !is_any_compressed(&data) && is_compressed(boot.e_fmt) {
                compress(boot.e_fmt.unwrap(), &data)?
            } else {
                data
            };
        hdr.set_extra_size(written_data.len() as u32);
        out.extend_from_slice(&written_data);
        file_align(&mut out, off_header, page_size);
    }

    // ---- recovery_dtbo ----
    let recv_file = in_path(RECV_DTBO_FILE);
    if recv_file.exists() {
        let data = fs::read(&recv_file)?;
        hdr.set_recovery_dtbo_offset(out.len() as u64);
        hdr.set_recovery_dtbo_size(data.len() as u32);
        out.extend_from_slice(&data);
        file_align(&mut out, off_header, page_size);
    }

    // ---- dtb ----
    let off_dtb = out.len();
    let dtb_file = in_path(DTB_FILE);
    if dtb_file.exists() {
        let data = fs::read(&dtb_file)?;
        hdr.set_dtb_size(data.len() as u32);
        out.extend_from_slice(&data);
        file_align(&mut out, off_header, page_size);
    }

    // ---- signature ----
    if boot.hdr.signature_size() > 0 {
        out.extend_from_slice(boot.signature());
        file_align(&mut out, off_header, page_size);
    }

    // ---- vendor ramdisk table ----
    // The table follows the page-aligned DTB allocation, not merely dtb_size.
    if !ramdisk_table_bytes.is_empty() {
        out.extend_from_slice(&ramdisk_table_bytes);
        // Bootconfig likewise follows the page-aligned table allocation while
        // vendor_ramdisk_table_size itself remains the raw table length.
        file_align(&mut out, off_header, page_size);
    }

    // ---- bootconfig ----
    let bootconfig_file = in_path(BOOTCONFIG_FILE);
    if bootconfig_file.exists() {
        let data = fs::read(&bootconfig_file)?;
        hdr.set_bootconfig_size(data.len() as u32);
        out.extend_from_slice(&data);
        file_align(&mut out, off_header, page_size);
    }

    // ---- vendor tails ----
    if boot.flags.seandroid {
        let tail = boot.tail();
        if tail.len() >= 16 {
            out.extend_from_slice(&tail[..16]);
        } else {
            out.extend_from_slice(b"SEANDROID\x00\x00\x00\x00\x00\x00\x00");
        }
        if boot.flags.dhtb {
            out.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
        }
    } else if boot.flags.lg_bump {
        let tail = boot.tail();
        if tail.len() >= 16 {
            out.extend_from_slice(&tail[..16]);
        } else {
            out.resize(out.len() + 16, 0xFF);
        }
    }

    let off_total = out.len();
    file_align(&mut out, off_header, page_size);

    // ---- vbmeta (AVB) ----
    let mut off_vbmeta: usize = 0;
    if boot.flags.avb {
        file_align_abs(&mut out, off_header, 4096);
        off_vbmeta = out.len();
        let mut vbmeta = boot.vbmeta_bytes().to_vec();
        if std::env::var_os("PATCHVBMETAFLAG").is_some() && vbmeta.len() >= 180 {
            // flags field at offset 176, big-endian
            vbmeta[176..180].copy_from_slice(&3u32.to_be_bytes());
        }
        out.extend_from_slice(&vbmeta);
    }

    if !boot.flags.chromeos && out.len() < boot.data.len() {
        let n = boot.data.len() - out.len();
        out.resize(out.len() + n, 0);
    }

    // ---- patch MTK header sizes ----
    if boot.flags.mtk_kernel {
        let sz = hdr.kernel_size();
        put_u32_le(&mut out, off_kernel, sz);
        hdr.set_kernel_size(sz + MTK_HDR_SIZE as u32);
    }
    if boot.flags.mtk_ramdisk {
        let sz = hdr.ramdisk_size();
        put_u32_le(&mut out, off_ramdisk, sz);
        hdr.set_ramdisk_size(sz + MTK_HDR_SIZE as u32);
    }

    hdr.set_header_size(hdr.hdr_size() as u32);

    // ---- id recomputation for header_version < 3 ----
    if hdr.header_version() < 3 && hdr.id().is_some() {
        let ver = hdr.header_version();
        let mut parts: Vec<Vec<u8>> = Vec::new();
        let mut push_seg = |off: usize, size: u32, parts: &mut Vec<Vec<u8>>| {
            parts.push(segment(&out, off, size as usize).to_vec());
            parts.push(size.to_le_bytes().to_vec());
        };
        push_seg(off_kernel, hdr.kernel_size(), &mut parts);
        push_seg(off_ramdisk, hdr.ramdisk_size(), &mut parts);
        push_seg(off_second, hdr.second_size(), &mut parts);
        if hdr.extra_size() > 0 {
            push_seg(off_extra, hdr.extra_size(), &mut parts);
        }
        if ver == 1 || ver == 2 {
            push_seg(
                hdr.recovery_dtbo_offset() as usize,
                hdr.recovery_dtbo_size(),
                &mut parts,
            );
        }
        if ver == 2 {
            push_seg(off_dtb, hdr.dtb_size(), &mut parts);
        }
        let refs: Vec<&[u8]> = parts.iter().map(|v| v.as_slice()).collect();
        let mut id = [0u8; 32];
        if boot.flags.sha256 {
            let mut h = Sha256::new();
            for p in &refs {
                h.update(p);
            }
            id[..32].copy_from_slice(&h.finalize());
        } else {
            let d = sha1(&refs);
            id[..20].copy_from_slice(&d);
        }
        hdr.set_id(&id);
    }

    hdr.print();

    // ---- write header ----
    {
        let hdr_bytes = hdr.to_bytes();
        if boot.flags.amonet {
            let space = hdr.hdr_space();
            let avail = space.saturating_sub(AMONET_MICROLOADER_SZ);
            let n = avail.min(hdr_bytes.len());
            let at = off_header + AMONET_MICROLOADER_SZ;
            if at + n <= out.len() {
                out[at..at + n].copy_from_slice(&hdr_bytes[..n]);
            }
        } else {
            let n = hdr_bytes.len().min(hdr.hdr_size() as usize);
            if off_header + n <= out.len() {
                out[off_header..off_header + n].copy_from_slice(&hdr_bytes[..n]);
            }
        }
    }

    // ---- AVB footer ----
    if boot.flags.avb && boot.avb_footer.is_some() && out.len() >= AVB_FOOTER_SIZE {
        let src_len = boot.data.len();
        let mut footer = [0u8; AVB_FOOTER_SIZE];
        if src_len >= AVB_FOOTER_SIZE {
            footer.copy_from_slice(&boot.data[src_len - AVB_FOOTER_SIZE..]);
        }
        put_u64_be(&mut footer, 12, off_total as u64);
        put_u64_be(&mut footer, 20, off_vbmeta as u64);
        let at = out.len() - AVB_FOOTER_SIZE;
        out[at..at + AVB_FOOTER_SIZE].copy_from_slice(&footer);
    }

    // ---- DHTB / Blob fixups ----
    if boot.flags.dhtb {
        if out.len() >= 44 {
            if pre_len >= 8 && pre_len <= boot.data.len() {
                out[..8].copy_from_slice(&boot.data[..8]);
            } else {
                out[..4].copy_from_slice(b"DHTB");
            }
            let sz = (off_total - pre_len.min(off_total)) as u32;
            put_u32_le(&mut out, 8, sz);
            let start = pre_len;
            let end = (start + sz as usize).min(out.len());
            if end > start {
                let digest = Sha256::digest(&out[start..end]);
                out[12..44].copy_from_slice(&digest);
            }
        }
    } else if boot.flags.blob {
        if out.len() >= 20 {
            let sz = (off_total - pre_len.min(off_total)) as u32;
            put_u32_le(&mut out, 16, sz);
        }
    }

    fs::write(out_img, &out)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compress::Format;
    use crate::cpio::{Cpio, CpioEntry};
    use crate::bootimg::BootImg;
    use std::collections::BTreeMap;

    fn align_up(v: usize, a: usize) -> usize {
        (v + a - 1) / a * a
    }

    fn pad_to(v: &mut Vec<u8>, a: usize) {
        let t = align_up(v.len(), a);
        v.resize(t, 0);
    }

    fn put32(b: &mut [u8], off: usize, v: u32) {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn put64(b: &mut [u8], off: usize, v: u64) {
        b[off..off + 8].copy_from_slice(&v.to_le_bytes());
    }

    fn make_cpio(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cp = Cpio::new();
        let mut entries: BTreeMap<String, CpioEntry> = BTreeMap::new();
        for (name, data) in files {
            entries.insert(
                name.to_string(),
                CpioEntry {
                    mode: 0o100644,
                    uid: 0,
                    gid: 0,
                    data: data.to_vec(),
                },
            );
        }
        cp.entries = entries;
        cp.to_bytes()
    }

    fn build_v2(kernel_raw: &[u8], ramdisk_raw: &[u8], dtb: &[u8]) -> Vec<u8> {
        let page = 2048usize;
        let hdr_size = 1660usize;
        let mut img = vec![0u8; page];
        img[0..8].copy_from_slice(b"ANDROID!");
        put32(&mut img, 8, kernel_raw.len() as u32);
        put32(&mut img, 12, 0x10008000);
        put32(&mut img, 16, ramdisk_raw.len() as u32);
        put32(&mut img, 20, 0x11000000);
        put32(&mut img, 24, 0);
        put32(&mut img, 28, 0);
        put32(&mut img, 32, 0x10000100);
        put32(&mut img, 36, page as u32);
        put32(&mut img, 40, 2); // header_version 2
        put32(&mut img, 44, crate::bootimg::encode_os_version(12, 0, 0, 2023, 5));
        let cmd = b"test cmdline";
        img[64..64 + cmd.len()].copy_from_slice(cmd);
        // v1 fields at 1632.. : recovery_dtbo_size, offset(u64), header_size
        put32(&mut img, 1632, 0);
        put64(&mut img, 1636, 0);
        put32(&mut img, 1644, hdr_size as u32);
        // v2 fields: dtb_size, dtb_addr
        put32(&mut img, 1648, dtb.len() as u32);
        put64(&mut img, 1652, 0x11f00000);

        img.extend_from_slice(kernel_raw);
        pad_to(&mut img, page);
        img.extend_from_slice(ramdisk_raw);
        pad_to(&mut img, page);
        img.extend_from_slice(dtb);
        pad_to(&mut img, page);
        img
    }

    /// AOSP mkbootimg vendor_boot v4 layout, built through the real
    /// header structs so offsets cannot drift from the parser:
    /// header (page-aligned) | ramdisk blob (no inter-entry padding,
    /// page-aligned as a whole) | dtb (page-aligned) | ramdisk table
    /// (page-aligned) | bootconfig (page-aligned).
    fn build_vendor_v4(
        ramdisks: &[(String, Vec<u8>, u32)],
        dtb: &[u8],
        bootconfig: &[u8],
    ) -> Vec<u8> {
        use crate::bootimg::{BootImgHdrVndV4, VendorRamdiskTableEntryV4};
        let page = 2048usize;

        let mut blob: Vec<u8> = Vec::new();
        let mut table: Vec<u8> = Vec::new();
        let mut offset: u32 = 0;
        for (name, data, ty) in ramdisks {
            let mut entry = VendorRamdiskTableEntryV4::default();
            entry.ramdisk_size = data.len() as u32;
            entry.ramdisk_offset = offset;
            entry.ramdisk_type = *ty;
            crate::bootimg::set_fixed(&mut entry.ramdisk_name, name);
            entry.board_id[0] = 0x11223344;
            table.extend_from_slice(&entry.to_bytes());
            blob.extend_from_slice(data);
            offset += data.len() as u32;
        }

        let mut h = BootImgHdrVndV4::default();
        h.v3.page_size = page as u32;
        h.v3.kernel_addr = 0x10008000;
        h.v3.ramdisk_addr = 0x11000000;
        h.v3.ramdisk_size = blob.len() as u32;
        h.v3.dtb_size = dtb.len() as u32;
        h.v3.dtb_addr = 0x11f00000;
        h.v3.tags_addr = 0x10000100;
        crate::bootimg::set_fixed(&mut h.v3.cmdline[..512], "vendor cmdline");
        crate::bootimg::set_fixed(&mut h.v3.name, "vendorboot");
        h.vendor_ramdisk_table_size = table.len() as u32;
        h.vendor_ramdisk_table_entry_num = ramdisks.len() as u32;
        h.vendor_ramdisk_table_entry_size = VendorRamdiskTableEntryV4::SIZE as u32;
        h.bootconfig_size = bootconfig.len() as u32;

        let mut img = h.to_bytes();
        pad_to(&mut img, page);
        img.extend_from_slice(&blob);
        pad_to(&mut img, page);
        img.extend_from_slice(dtb);
        pad_to(&mut img, page);
        img.extend_from_slice(&table);
        pad_to(&mut img, page);
        img.extend_from_slice(bootconfig);
        pad_to(&mut img, page);
        img
    }

    /// AOSP mkbootimg boot v4 layout: header (4096) | kernel (4096) |
    /// ramdisk (4096) | signature (4096, only when present).
    fn build_boot_v4(kernel_raw: &[u8], ramdisk_raw: &[u8], signature: &[u8]) -> Vec<u8> {
        use crate::bootimg::BootImgHdrV4;
        let page = 4096usize;
        let mut h = BootImgHdrV4::default();
        h.v3.kernel_size = kernel_raw.len() as u32;
        h.v3.ramdisk_size = ramdisk_raw.len() as u32;
        h.v3.os_version = crate::bootimg::encode_os_version(13, 0, 0, 2024, 1);
        h.signature_size = signature.len() as u32;
        crate::bootimg::set_fixed(&mut h.v3.cmdline[..512], "boot v4 cmdline");
        crate::bootimg::set_fixed(
            &mut h.v3.cmdline[512..],
            "androidboot.test=1",
        );

        let mut img = h.to_bytes();
        pad_to(&mut img, page);
        img.extend_from_slice(kernel_raw);
        pad_to(&mut img, page);
        img.extend_from_slice(ramdisk_raw);
        pad_to(&mut img, page);
        if !signature.is_empty() {
            img.extend_from_slice(signature);
            pad_to(&mut img, page);
        }
        img
    }

    #[test]
    fn unpack_repack_v2_and_modify() {
        let dir = tempfile::tempdir().unwrap();
        let kernel_plain: Vec<u8> = b"KERNELDATA-".repeat(200);
        let kernel_gz = crate::compress::compress(Format::Gzip, &kernel_plain).unwrap();
        let ramdisk_cpio = make_cpio(&[
            ("init", b"#!/bin/sh\necho hi\n"),
            ("test.txt", b"hello ramdisk"),
        ]);
        let ramdisk_gz = crate::compress::compress(Format::Gzip, &ramdisk_cpio).unwrap();
        let dtb: Vec<u8> = (0..64u32).map(|i| i as u8).collect();
        let img = build_v2(&kernel_gz, &ramdisk_gz, &dtb);
        let src = dir.path().join("boot.img");
        fs::write(&src, &img).unwrap();

        // parse sanity (v2 layout)
        let parsed = BootImg::parse(img.clone());
        assert!(parsed.is_ok(), "v2 parse failed: {:?}", parsed.err());
        let parsed = parsed.unwrap();
        assert_eq!(parsed.hdr.header_version(), 2);
        assert_eq!(parsed.hdr.cmdline(), "test cmdline");

        let out_root = dir.path().join("out");
        let rc = crate::bootimg::unpack::unpack_boot(&src, Some(&out_root), false).unwrap();
        assert_eq!(rc, 0);
        let unpacked = out_root.join("boot");
        assert!(unpacked.join("header").exists());
        assert_eq!(fs::read(unpacked.join("kernel")).unwrap(), kernel_plain);
        assert!(unpacked.join("ramdisk").join("init").exists());
        assert_eq!(
            fs::read(unpacked.join("ramdisk").join("test.txt")).unwrap(),
            b"hello ramdisk"
        );
        assert_eq!(fs::read(unpacked.join("dtb")).unwrap(), dtb);
        assert!(unpacked.join("boot.img").exists());

        // repack
        let repacked = dir.path().join("repacked.img");
        repack_boot(&src, &repacked, false, Some(&unpacked)).unwrap();
        let data = fs::read(&repacked).unwrap();
        let parsed2 = BootImg::parse(data).unwrap();
        assert_eq!(parsed2.hdr.cmdline(), "test cmdline");
        assert_eq!(
            parsed2.hdr.os_version(),
            crate::bootimg::encode_os_version(12, 0, 0, 2023, 5)
        );
        // kernel identical after decompression
        let kfmt = parsed2.k_fmt.unwrap();
        let kdec = crate::compress::decompress(kfmt, parsed2.kernel()).unwrap();
        assert_eq!(kdec, kernel_plain);
        // ramdisk cpio entries identical, uid/gid 0
        let rfmt = parsed2.r_fmt.unwrap();
        let rdec = crate::compress::decompress(rfmt, parsed2.ramdisk()).unwrap();
        let cp = Cpio::load_bytes(&rdec).unwrap();
        assert_eq!(cp.entries.get("test.txt").unwrap().data, b"hello ramdisk");
        assert_eq!(cp.entries.get("test.txt").unwrap().uid, 0);
        assert_eq!(cp.entries.get("test.txt").unwrap().gid, 0);
        assert!(cp.entries.contains_key("init"));

        // modify a file and cmdline, repack again
        fs::write(unpacked.join("ramdisk").join("test.txt"), b"modified!").unwrap();
        let hdr_path = unpacked.join("header");
        let mut hdr_text = fs::read_to_string(&hdr_path).unwrap();
        hdr_text = hdr_text.replace("test cmdline", "modified cmdline");
        fs::write(&hdr_path, hdr_text).unwrap();

        let repacked2 = dir.path().join("repacked2.img");
        repack_boot(&src, &repacked2, false, Some(&unpacked)).unwrap();
        let parsed3 = BootImg::parse(fs::read(&repacked2).unwrap()).unwrap();
        assert_eq!(parsed3.hdr.cmdline(), "modified cmdline");
        let rfmt3 = parsed3.r_fmt.unwrap();
        let rdec3 = crate::compress::decompress(rfmt3, parsed3.ramdisk()).unwrap();
        let cp3 = Cpio::load_bytes(&rdec3).unwrap();
        assert_eq!(cp3.entries.get("test.txt").unwrap().data, b"modified!");
    }

    #[test]
    fn boot_v4_unpack_repack_byte_identical_all_formats() {
        // The ramdisk must be recompressed with the same format it was
        // unpacked with; with no changes the image is byte-identical.
        let formats = [
            Format::Gzip,
            Format::Lz4Legacy,
            Format::Lz4,
            Format::Xz,
            Format::Lzma,
            Format::Zstd,
            Format::Bzip2,
        ];
        for fmt in formats {
            let dir = tempfile::tempdir().unwrap();
            let kernel_plain: Vec<u8> = b"V4KERNEL-".repeat(300);
            let kernel_gz = crate::compress::compress(Format::Gzip, &kernel_plain).unwrap();
            let ramdisk_cpio = make_cpio(&[
                ("init", b"#!/bin/sh\necho v4\n"),
                ("test.txt", b"hello v4 ramdisk"),
            ]);
            let ramdisk_comp = crate::compress::compress(fmt, &ramdisk_cpio).unwrap();
            let signature: Vec<u8> = (0..64u32).map(|i| 0xC0u8.wrapping_add(i as u8)).collect();
            let img = build_boot_v4(&kernel_gz, &ramdisk_comp, &signature);
            let src = dir.path().join("boot.img");
            fs::write(&src, &img).unwrap();

            let parsed = BootImg::parse(img.clone()).unwrap();
            assert_eq!(parsed.hdr.header_version(), 4, "{fmt:?}");
            assert_eq!(parsed.r_fmt, Some(fmt), "{fmt:?} detected format");
            assert_eq!(parsed.signature(), signature.as_slice());

            let out_root = dir.path().join("out");
            let rc =
                crate::bootimg::unpack::unpack_boot(&src, Some(&out_root), false).unwrap();
            assert_eq!(rc, 0);
            let unpacked = out_root.join("boot");
            assert_eq!(
                fs::read(unpacked.join("ramdisk").join("test.txt")).unwrap(),
                b"hello v4 ramdisk"
            );

            let repacked = dir.path().join("repacked.img");
            repack_boot(&src, &repacked, false, Some(&unpacked)).unwrap();
            let data = fs::read(&repacked).unwrap();
            assert_eq!(data, img, "{fmt:?} v4 unpack->repack not byte-identical");

            let parsed2 = BootImg::parse(data).unwrap();
            assert_eq!(parsed2.r_fmt, Some(fmt), "{fmt:?} repacked format");
            assert_eq!(parsed2.hdr.signature_size(), signature.len() as u32);
            assert_eq!(parsed2.signature(), signature.as_slice());
        }
    }

    #[test]
    fn boot_v4_modified_ramdisk_keeps_original_format() {
        for fmt in [Format::Gzip, Format::Lz4Legacy, Format::Xz, Format::Zstd] {
            let dir = tempfile::tempdir().unwrap();
            let kernel = b"KERNEL-v4-plain".repeat(100);
            let ramdisk_cpio = make_cpio(&[("test.txt", b"before")]);
            let ramdisk_comp = crate::compress::compress(fmt, &ramdisk_cpio).unwrap();
            let img = build_boot_v4(&kernel, &ramdisk_comp, &[]);
            let src = dir.path().join("boot.img");
            fs::write(&src, &img).unwrap();

            let out_root = dir.path().join("out");
            crate::bootimg::unpack::unpack_boot(&src, Some(&out_root), false).unwrap();
            let unpacked = out_root.join("boot");
            fs::write(
                unpacked.join("ramdisk").join("test.txt"),
                b"after-modification",
            )
            .unwrap();

            let repacked = dir.path().join("repacked.img");
            repack_boot(&src, &repacked, false, Some(&unpacked)).unwrap();
            let parsed = BootImg::parse(fs::read(&repacked).unwrap()).unwrap();
            assert_eq!(parsed.r_fmt, Some(fmt), "{fmt:?} format changed");
            let dec = crate::compress::decompress(fmt, parsed.ramdisk()).unwrap();
            let cp = Cpio::load_bytes(&dec).unwrap();
            assert_eq!(
                cp.entries.get("test.txt").unwrap().data,
                b"after-modification"
            );
        }
    }

    #[test]
    fn unpack_repack_vendor_v4() {
        let dir = tempfile::tempdir().unwrap();
        let cpio1 = make_cpio(&[("init1", b"one")]);
        let cpio2 = make_cpio(&[("init2", b"two")]);
        // Mixed per-entry formats: each entry must keep its own format.
        let rd1 = crate::compress::compress(Format::Gzip, &cpio1).unwrap();
        let rd2 = crate::compress::compress(Format::Lz4Legacy, &cpio2).unwrap();
        let dtb: Vec<u8> = (0..32u32).map(|i| 0xA0u8.wrapping_add(i as u8)).collect();
        let bootconfig = b"androidboot.test=1\n";
        let img = build_vendor_v4(
            &[
                (
                    "platform_rd".to_string(),
                    rd1.clone(),
                    crate::bootimg::VENDOR_RAMDISK_TYPE_PLATFORM,
                ),
                (
                    "dlkm_rd".to_string(),
                    rd2.clone(),
                    crate::bootimg::VENDOR_RAMDISK_TYPE_DLKM,
                ),
            ],
            &dtb,
            bootconfig,
        );
        let parsed = BootImg::parse(img.clone()).unwrap();
        assert!(parsed.hdr.is_vendor());
        assert_eq!(parsed.hdr.header_version(), 4);
        assert_eq!(parsed.hdr.vendor_ramdisk_table_entry_num(), 2);
        assert_eq!(
            parsed.hdr.vendor_ramdisk_table_entry_size(),
            crate::bootimg::VendorRamdiskTableEntryV4::SIZE as u32
        );
        assert_eq!(
            parsed.hdr.vendor_ramdisk_table_size(),
            (2 * crate::bootimg::VendorRamdiskTableEntryV4::SIZE) as u32
        );
        assert_eq!(parsed.hdr.bootconfig_size(), bootconfig.len() as u32);
        // AOSP offsets: blob starts right after the page-aligned header,
        // DTB after the page-aligned blob, table after the page-aligned
        // DTB, bootconfig after the page-aligned table.
        let page = 2048usize;
        let blob_start = align_up(crate::bootimg::BootImgHdrVndV4::SIZE, page);
        assert_eq!(parsed.ramdisk_range.start, blob_start);
        assert_eq!(
            parsed.dtb_range.start,
            align_up(blob_start + rd1.len() + rd2.len(), page)
        );
        assert_eq!(
            parsed.vendor_ramdisk_table_range.start,
            align_up(parsed.dtb_range.start + dtb.len(), page)
        );
        assert_eq!(
            parsed.bootconfig_range.start,
            align_up(
                parsed.vendor_ramdisk_table_range.start
                    + 2 * crate::bootimg::VendorRamdiskTableEntryV4::SIZE,
                page
            )
        );

        let src = dir.path().join("vendor_boot.img");
        fs::write(&src, &img).unwrap();
        let out_root = dir.path().join("vout");
        let rc = crate::bootimg::unpack::unpack_boot(&src, Some(&out_root), false).unwrap();
        assert_eq!(rc, 0);
        let unpacked = out_root.join("vendor_boot");
        let vdir = unpacked.join("vendor_ramdisk");
        assert!(vdir.is_dir());
        assert_eq!(
            fs::read(vdir.join("platform_rd").join("init1")).unwrap(),
            b"one"
        );
        assert_eq!(fs::read(vdir.join("dlkm_rd").join("init2")).unwrap(), b"two");
        assert_eq!(fs::read(unpacked.join("bootconfig")).unwrap(), bootconfig);
        assert_eq!(fs::read(unpacked.join("dtb")).unwrap(), dtb);

        let repacked = dir.path().join("vendor_repacked.img");
        repack_boot(&src, &repacked, false, Some(&unpacked)).unwrap();
        let data = fs::read(&repacked).unwrap();
        assert_eq!(data, img, "vendor v4 unpack->repack not byte-identical");

        let parsed2 = BootImg::parse(data).unwrap();
        assert_eq!(parsed2.hdr.vendor_ramdisk_table_entry_num(), 2);
        assert_eq!(parsed2.bootconfig(), bootconfig);
        assert_eq!(parsed2.dtb(), dtb.as_slice());
        let entries = parsed2.vendor_ramdisk_entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "platform_rd");
        assert_eq!(entries[0].ty, crate::bootimg::VENDOR_RAMDISK_TYPE_PLATFORM);
        assert_eq!(entries[0].size, rd1.len() as u32);
        assert_eq!(entries[0].offset, 0);
        assert_eq!(entries[0].board_id[0], 0x11223344);
        assert_eq!(entries[1].name, "dlkm_rd");
        assert_eq!(entries[1].ty, crate::bootimg::VENDOR_RAMDISK_TYPE_DLKM);
        assert_eq!(entries[1].size, rd2.len() as u32);
        assert_eq!(entries[1].offset, rd1.len() as u32);
        // Per-entry formats preserved.
        let blob = parsed2.ramdisk();
        let e0 = &blob[entries[0].offset as usize
            ..(entries[0].offset + entries[0].size) as usize];
        let e1 = &blob[entries[1].offset as usize
            ..(entries[1].offset + entries[1].size) as usize];
        assert_eq!(check_fmt_lg(e0), Some(Format::Gzip));
        assert_eq!(check_fmt_lg(e1), Some(Format::Lz4Legacy));
        assert_eq!(e0, rd1.as_slice());
        assert_eq!(e1, rd2.as_slice());
    }

    #[test]
    fn vendor_v4_modified_entry_keeps_format_and_recomputes_offsets() {
        let dir = tempfile::tempdir().unwrap();
        let cpio1 = make_cpio(&[("init1", b"one")]);
        let cpio2 = make_cpio(&[("init2", b"two")]);
        let rd1 = crate::compress::compress(Format::Xz, &cpio1).unwrap();
        let rd2 = crate::compress::compress(Format::Zstd, &cpio2).unwrap();
        let dtb: Vec<u8> = (0..32u32).map(|i| 0xA0u8.wrapping_add(i as u8)).collect();
        let bootconfig = b"androidboot.test=1\n";
        let img = build_vendor_v4(
            &[
                (
                    "platform_rd".to_string(),
                    rd1,
                    crate::bootimg::VENDOR_RAMDISK_TYPE_PLATFORM,
                ),
                (
                    "dlkm_rd".to_string(),
                    rd2,
                    crate::bootimg::VENDOR_RAMDISK_TYPE_DLKM,
                ),
            ],
            &dtb,
            bootconfig,
        );
        let src = dir.path().join("vendor_boot.img");
        fs::write(&src, &img).unwrap();

        let out_root = dir.path().join("vout");
        crate::bootimg::unpack::unpack_boot(&src, Some(&out_root), false).unwrap();
        let unpacked = out_root.join("vendor_boot");
        // Grow the first ramdisk: second entry offset, header ramdisk_size,
        // DTB/table/bootconfig placement must all shift accordingly, while
        // each entry keeps its own compression format.
        fs::write(
            unpacked
                .join("vendor_ramdisk")
                .join("platform_rd")
                .join("init1"),
            b"one-but-much-longer-content-than-before",
        )
        .unwrap();
        fs::write(
            unpacked.join("bootconfig"),
            b"androidboot.test=1\nandroidboot.extra=2\n",
        )
        .unwrap();

        let repacked = dir.path().join("vendor_repacked.img");
        repack_boot(&src, &repacked, false, Some(&unpacked)).unwrap();
        let parsed = BootImg::parse(fs::read(&repacked).unwrap()).unwrap();
        let entries = parsed.vendor_ramdisk_entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].offset, 0);
        assert_eq!(entries[1].offset, entries[0].size);
        assert_eq!(
            parsed.hdr.ramdisk_size(),
            entries[0].size + entries[1].size
        );
        assert_eq!(
            parsed.hdr.vendor_ramdisk_table_size(),
            (2 * crate::bootimg::VendorRamdiskTableEntryV4::SIZE) as u32
        );
        assert_eq!(parsed.hdr.vendor_ramdisk_table_entry_num(), 2);
        assert_eq!(
            parsed.bootconfig(),
            b"androidboot.test=1\nandroidboot.extra=2\n"
        );
        assert_eq!(
            parsed.hdr.bootconfig_size(),
            parsed.bootconfig().len() as u32
        );
        assert_eq!(parsed.dtb(), dtb.as_slice());

        let blob = parsed.ramdisk();
        let e0 = &blob[entries[0].offset as usize
            ..(entries[0].offset + entries[0].size) as usize];
        let e1 = &blob[entries[1].offset as usize
            ..(entries[1].offset + entries[1].size) as usize];
        assert_eq!(check_fmt_lg(e0), Some(Format::Xz));
        assert_eq!(check_fmt_lg(e1), Some(Format::Zstd));
        let dec0 = crate::compress::decompress(Format::Xz, e0).unwrap();
        let cp0 = Cpio::load_bytes(&dec0).unwrap();
        assert_eq!(
            cp0.entries.get("init1").unwrap().data,
            b"one-but-much-longer-content-than-before"
        );
    }
}
