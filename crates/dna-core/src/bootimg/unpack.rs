use std::fs;
use std::path::{Path, PathBuf};

use crate::compress::{decompress, detect, Format};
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

/// Port of `check_fmt_lg`: an LZ4_LEGACY stream whose blocks overrun the
/// buffer (i.e. it carries the trailing LG 4-byte size marker) is Lz4Lg.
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

/// Port of `dump()`: only writes when size > 0.
fn dump(path: &Path, buf: &[u8]) -> Result<()> {
    if buf.is_empty() {
        return Ok(());
    }
    fs::write(path, buf)?;
    Ok(())
}

fn dump_maybe_decompressed(
    path: &Path,
    data: &[u8],
    fmt: Option<Format>,
    skip_decomp: bool,
) -> Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    if !skip_decomp && is_compressed(fmt) {
        let out = decompress(fmt.unwrap(), data)?;
        fs::write(path, out)?;
    } else {
        fs::write(path, data)?;
    }
    Ok(())
}

fn vendor_entry_name(entry: &[u8]) -> String {
    if entry.len() < 44 {
        return String::new();
    }
    let raw = &entry[12..44];
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).into_owned()
}

pub fn unpack_boot(image: &Path, out_dir: Option<&Path>, skip_decomp: bool) -> Result<i32> {
    let boot = BootImg::open(image)?;

    let base_name: String = image
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    let out_root: PathBuf = match out_dir {
        Some(dir) if !dir.as_os_str().is_empty() => {
            let mut name = base_name.clone();
            if let Some(dot) = name.rfind('.') {
                if dot != 0 {
                    name.truncate(dot);
                }
            }
            if name.is_empty() {
                name = base_name.clone();
            }
            let root = dir.join(name);
            fs::create_dir_all(&root)?;
            eprintln!("Output directory: [{}]", root.display());
            root
        }
        _ => PathBuf::from("."),
    };

    let out_path = |file: &str| out_root.join(file);

    // header
    boot.hdr.dump_hdr_file(&out_path(HEADER_FILE))?;

    // kernel (decompressed if compressed and !skip_decomp)
    dump_maybe_decompressed(
        &out_path(KERNEL_FILE),
        boot.kernel(),
        boot.k_fmt,
        skip_decomp,
    )?;

    // kernel_dtb
    dump(&out_path(KER_DTB_FILE), boot.kernel_dtb())?;

    // ramdisk / vendor ramdisks
    if boot.hdr.vendor_ramdisk_table_size() > 0 {
        let vnd_dir = out_path(VND_RAMDISK_DIR);
        fs::create_dir_all(&vnd_dir)?;
        let table = boot.vendor_ramdisk_table();
        let ramdisk = boot.ramdisk();
        let entry_size = {
            let s = boot.hdr.vendor_ramdisk_table_entry_size() as usize;
            if s == 0 {
                108
            } else {
                s
            }
        };
        let num = boot.hdr.vendor_ramdisk_table_entry_num() as usize;
        for i in 0..num {
            let start = i * entry_size;
            if start + entry_size > table.len() {
                break;
            }
            let entry = &table[start..start + entry_size];
            if entry.len() < 12 {
                continue;
            }
            let size = u32::from_le_bytes([entry[0], entry[1], entry[2], entry[3]]) as usize;
            let offset =
                u32::from_le_bytes([entry[4], entry[5], entry[6], entry[7]]) as usize;
            let name = vendor_entry_name(entry);
            let file_name = if name.is_empty() {
                RAMDISK_FILE.to_string()
            } else {
                format!("{}.cpio", name)
            };
            if offset > ramdisk.len() {
                continue;
            }
            let end = offset.saturating_add(size).min(ramdisk.len());
            let data = &ramdisk[offset..end];
            if data.is_empty() {
                continue;
            }
            let fmt = check_fmt_lg(data);
            dump_maybe_decompressed(&vnd_dir.join(&file_name), data, fmt, skip_decomp)?;
        }
    } else {
        dump_maybe_decompressed(
            &out_path(RAMDISK_FILE),
            boot.ramdisk(),
            boot.r_fmt,
            skip_decomp,
        )?;
    }

    // auto-extract ramdisk.cpio -> ramdisk/
    let ramdisk_file = out_path(RAMDISK_FILE);
    if !skip_decomp && ramdisk_file.exists() {
        eprintln!("Extracting {} -> ramdisk/", RAMDISK_FILE);
        match Cpio::load_file(&ramdisk_file) {
            Ok(cp) => {
                let dest = out_path("ramdisk");
                if let Err(e) = cp.extract_to(&dest) {
                    eprintln!("extract ramdisk: {}", e);
                } else {
                    let _ = fs::remove_file(&ramdisk_file);
                }
            }
            Err(e) => {
                eprintln!("load {}: {}", RAMDISK_FILE, e);
            }
        }
    }

    // auto-extract vendor_ramdisk/*.cpio -> same-name dir
    let vnd_dir = out_path(VND_RAMDISK_DIR);
    if !skip_decomp && vnd_dir.exists() {
        let mut names: Vec<String> = Vec::new();
        if let Ok(rd) = fs::read_dir(&vnd_dir) {
            for ent in rd.flatten() {
                names.push(ent.file_name().to_string_lossy().into_owned());
            }
        }
        names.sort();
        for fname in names {
            if fname.starts_with('.') || !fname.ends_with(".cpio") {
                continue;
            }
            let in_path = vnd_dir.join(&fname);
            let stem = &fname[..fname.len() - 5];
            let cpio_out_dir = vnd_dir.join(stem);
            eprintln!(
                "Extracting {} -> {}",
                in_path.display(),
                cpio_out_dir.display()
            );
            match Cpio::load_file(&in_path) {
                Ok(cp) => {
                    if let Err(e) = cp.extract_to(&cpio_out_dir) {
                        eprintln!("extract {}: {}", in_path.display(), e);
                    } else {
                        let _ = fs::remove_file(&in_path);
                    }
                }
                Err(e) => eprintln!("load {}: {}", in_path.display(), e),
            }
        }
    }

    // second
    dump(&out_path(SECOND_FILE), boot.second())?;

    // extra (decompressed when compressed)
    dump_maybe_decompressed(&out_path(EXTRA_FILE), boot.extra(), boot.e_fmt, skip_decomp)?;

    // recovery_dtbo
    dump(&out_path(RECV_DTBO_FILE), boot.recovery_dtbo())?;

    // dtb
    dump(&out_path(DTB_FILE), boot.dtb())?;

    // bootconfig
    dump(&out_path(BOOTCONFIG_FILE), boot.bootconfig())?;

    // copy of the original image
    if !base_name.is_empty() {
        fs::write(out_root.join(&base_name), &boot.data)?;
    }

    Ok(if boot.flags.chromeos { 2 } else { 0 })
}

#[allow(dead_code)]
fn _unused(_: DnaError) {}
