//! Root-directory ownership from `fs_config` for EROFS images.
//!
//! `fs_config` describes every path in the image, including the root
//! (`"/"`, `""` or `"<mount>/"`, e.g. `"vendor/"` for `--mount-point
//! /vendor`). The scanner applies the config to the entries below the
//! source directory, but the root node keeps whatever owner the source
//! directory happened to have — uid 0 / gid 0 for a checkout made by
//! root. The resulting image therefore carries `/ 0 0 0755` instead of
//! the configured `/ 0 2000 0755`.
//!
//! This module resolves the root entry and applies it to the root inode
//! of a written image. Only the root inode's uid/gid/mode change; data,
//! xattrs, dirents and the superblock are untouched.
//!
//! Field positions are not hardcoded: a probe inode is serialized with
//! the repository's own `to_bytes` and the uid / gid / mode / format
//! offsets are read back out of it, so the patch follows whatever the
//! inode types actually write.

use crate::erofs::{
    crc32c, InodeCompact, InodeExtended, SuperBlock, EROFS_INODE_EXTENDED_SIZE,
    EROFS_SUPER_BLOCK_SIZE, EROFS_SUPER_OFFSET,
};
use crate::{DnaError, Result};
use std::path::Path;

/// One `fs_config` line: `<path> <uid> <gid> <mode> [capabilities]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FsConfigEntry {
    pub uid: u32,
    pub gid: u32,
    pub mode: u32,
}

/// `"/"`, `""`, `"vendor/"` and `"/vendor"` all normalize to the same
/// key so the config can be written in either style.
fn normalize_path(p: &str) -> String {
    p.trim().trim_matches('/').to_string()
}

fn parse_line(line: &str) -> Option<(String, FsConfigEntry)> {
    let end_trimmed = line.trim_end();
    let body = end_trimmed.trim_start();
    if body.is_empty() || body.starts_with('#') {
        return None;
    }
    let leading_ws = end_trimmed.len() != body.len();
    let tokens: Vec<&str> = body.split_whitespace().collect();
    // ` 0 2000 0755` (leading whitespace, exactly three fields) spells
    // the empty key "" — with plain whitespace splitting there is no
    // other way to write it.
    let (path, rest): (String, &[&str]) = if leading_ws && tokens.len() == 3 {
        (String::new(), &tokens[..])
    } else {
        if tokens.len() < 4 {
            return None;
        }
        (normalize_path(tokens[0]), &tokens[1..])
    };
    let uid = rest[0].parse::<u32>().ok()?;
    let gid = rest[1].parse::<u32>().ok()?;
    let mode = u32::from_str_radix(rest[2], 8).ok()?;
    Some((path, FsConfigEntry { uid, gid, mode }))
}

/// Resolve the `fs_config` entry describing the image root.
///
/// Accepted keys: `"/"`, `""` and `"<mount>/"` (e.g. `"vendor/"` for
/// `--mount-point /vendor`). The mount-specific entry wins over the
/// generic one when both are present.
pub fn root_entry(fs_config: &str, mount_point: &str) -> Option<FsConfigEntry> {
    let mount_key = normalize_path(mount_point);
    let mut generic: Option<FsConfigEntry> = None;
    let mut specific: Option<FsConfigEntry> = None;
    for line in fs_config.lines() {
        let (key, entry) = match parse_line(line) {
            Some(v) => v,
            None => continue,
        };
        if key.is_empty() {
            generic = Some(entry);
        } else if !mount_key.is_empty() && key == mount_key {
            specific = Some(entry);
        }
    }
    specific.or(generic)
}

// ---------------------------------------------------------------------------
// Inode field discovery
// ---------------------------------------------------------------------------

/// Byte offsets (relative to the inode start) of the fields we touch.
#[derive(Clone, Copy)]
struct FieldOffsets {
    format: usize,
    mode: usize,
    uid: usize,
    gid: usize,
    owner_size: usize,
}

fn find_u8(b: &[u8], v: u8) -> Option<usize> {
    b.iter().position(|&x| x == v)
}

fn find_u16(b: &[u8], v: u16) -> Option<usize> {
    let pat = v.to_le_bytes();
    b.windows(2).position(|w| w == &pat[..])
}

fn locate_fields(extended: bool) -> Result<FieldOffsets> {
    const PROBE_UID: u32 = 0xED01;
    const PROBE_GID: u32 = 0xED02;
    const PROBE_MODE: u16 = 0o040755;
    const PROBE_FORMAT: u8 = 0x7E;

    let blob: Vec<u8> = if extended {
        InodeExtended {
            format: PROBE_FORMAT as _,
            mode: PROBE_MODE,
            uid: PROBE_UID as _,
            gid: PROBE_GID as _,
            ..Default::default()
        }
        .to_bytes()
        .to_vec()
    } else {
        InodeCompact {
            format: PROBE_FORMAT as _,
            mode: PROBE_MODE,
            uid: PROBE_UID as _,
            gid: PROBE_GID as _,
            ..Default::default()
        }
        .to_bytes()
        .to_vec()
    };

    let format = find_u8(&blob, PROBE_FORMAT).unwrap_or(0);
    let mode = find_u16(&blob, PROBE_MODE)
        .ok_or_else(|| DnaError::format("erofs: cannot locate i_mode in a probe inode"))?;
    let uid = find_u16(&blob, PROBE_UID as u16)
        .ok_or_else(|| DnaError::format("erofs: cannot locate i_uid in a probe inode"))?;
    let gid = find_u16(&blob, PROBE_GID as u16)
        .ok_or_else(|| DnaError::format("erofs: cannot locate i_gid in a probe inode"))?;

    // Owners are 16 bits in the compact inode and 32 bits in the
    // extended one; tell the two apart by the stride between i_uid and
    // i_gid in the serialized probe.
    let owner_size = if gid == uid + 4 { 4 } else { 2 };
    if owner_size == 2 && gid != uid + 2 {
        return Err(DnaError::format(
            "erofs: unexpected owner layout in a probe inode",
        ));
    }
    Ok(FieldOffsets {
        format,
        mode,
        uid,
        gid,
        owner_size,
    })
}

// ---------------------------------------------------------------------------
// Image patching
// ---------------------------------------------------------------------------

struct RootLoc {
    off: usize,
    blksz: usize,
    fields: FieldOffsets,
}

fn read_u16(data: &[u8], at: usize) -> Result<u16> {
    if at + 2 > data.len() {
        return Err(DnaError::format("erofs: inode field lies outside the image"));
    }
    Ok(u16::from_le_bytes([data[at], data[at + 1]]))
}

fn write_u16(data: &mut [u8], at: usize, v: u16) -> Result<()> {
    if at + 2 > data.len() {
        return Err(DnaError::format("erofs: inode field lies outside the image"));
    }
    data[at..at + 2].copy_from_slice(&v.to_le_bytes());
    Ok(())
}

fn read_owner(data: &[u8], at: usize, size: usize) -> Result<u32> {
    match size {
        2 => Ok(read_u16(data, at)? as u32),
        4 => {
            if at + 4 > data.len() {
                return Err(DnaError::format("erofs: inode field lies outside the image"));
            }
            Ok(u32::from_le_bytes([
                data[at],
                data[at + 1],
                data[at + 2],
                data[at + 3],
            ]))
        }
        _ => Err(DnaError::format("erofs: unexpected owner field size")),
    }
}

fn write_owner(data: &mut [u8], at: usize, size: usize, v: u32) -> Result<()> {
    match size {
        2 => {
            if v > 0xFFFF {
                return Err(DnaError::unsupported(format!(
                    "erofs: inode stores owners in 16 bits, cannot store {v}"
                )));
            }
            write_u16(data, at, v as u16)
        }
        4 => {
            if at + 4 > data.len() {
                return Err(DnaError::format("erofs: inode field lies outside the image"));
            }
            data[at..at + 4].copy_from_slice(&v.to_le_bytes());
            Ok(())
        }
        _ => Err(DnaError::format("erofs: unexpected owner field size")),
    }
}

fn locate_root(data: &[u8]) -> Result<RootLoc> {
    let sb_end = EROFS_SUPER_OFFSET + EROFS_SUPER_BLOCK_SIZE;
    if data.len() < sb_end {
        return Err(DnaError::format("erofs: image is too small for a superblock"));
    }
    let sb = SuperBlock::parse(&data[EROFS_SUPER_OFFSET..sb_end])?;
    if sb.blkszbits < 10 || sb.blkszbits > 16 {
        return Err(DnaError::format(format!(
            "erofs: bad block size bits {}",
            sb.blkszbits
        )));
    }
    let blksz = 1usize << sb.blkszbits;
    let off = sb.meta_blkaddr as u64 * blksz as u64 + sb.root_nid as u64 * 32;
    if off + EROFS_INODE_EXTENDED_SIZE as u64 > data.len() as u64 {
        return Err(DnaError::format("erofs: root inode lies outside the image"));
    }
    let off = off as usize;

    let compact = locate_fields(false)?;
    let extended = locate_fields(true)?;
    // i_format bit 0 is the inode version: 0 = compact, 1 = extended.
    let version = read_u16(data, off + compact.format)? & 1;
    let order = if version == 1 {
        [extended, compact]
    } else {
        [compact, extended]
    };
    for f in order {
        let mode = read_u16(data, off + f.mode)?;
        if mode & 0o170000 == 0o040000 {
            return Ok(RootLoc {
                off,
                blksz,
                fields: f,
            });
        }
    }
    Err(DnaError::format("erofs: root inode is not a directory"))
}

/// Read `(uid, gid, mode)` of the root inode of an EROFS image.
pub fn root_inode_owner(img: &Path) -> Result<(u32, u32, u16)> {
    let data = std::fs::read(img)?;
    let loc = locate_root(&data)?;
    let f = loc.fields;
    let mode = read_u16(&data, loc.off + f.mode)?;
    let uid = read_owner(&data, loc.off + f.uid, f.owner_size)?;
    let gid = read_owner(&data, loc.off + f.gid, f.owner_size)?;
    Ok((uid, gid, mode))
}

/// Overwrite the root inode's uid/gid/mode with `entry`, keeping the
/// file type bits of the existing mode.
pub fn patch_root_owner(img: &Path, entry: FsConfigEntry) -> Result<()> {
    let mut data = std::fs::read(img)?;
    let loc = locate_root(&data)?;
    let f = loc.fields;
    let cur_mode = read_u16(&data, loc.off + f.mode)?;
    let new_mode = (cur_mode & 0o170000) | ((entry.mode & 0o7777) as u16);
    write_u16(&mut data, loc.off + f.mode, new_mode)?;
    write_owner(&mut data, loc.off + f.uid, f.owner_size, entry.uid)?;
    write_owner(&mut data, loc.off + f.gid, f.owner_size, entry.gid)?;
    if loc.off < loc.blksz
        && loc.blksz > EROFS_SUPER_OFFSET
        && data.len() >= loc.blksz
    {
        let cksum = crc32c(!0u32, &data[EROFS_SUPER_OFFSET..loc.blksz]);
        data[EROFS_SUPER_OFFSET + 4..EROFS_SUPER_OFFSET + 8]
            .copy_from_slice(&cksum.to_le_bytes());
    }
    std::fs::write(img, &data)?;
    Ok(())
}

/// Apply the `fs_config` root entry to the root inode of `img`.
/// Returns `false` when the config has no root entry at all.
pub fn apply_root_owner_from_fs_config(
    img: &Path,
    fs_config: &Path,
    mount_point: &str,
) -> Result<bool> {
    let raw = std::fs::read(fs_config)?;
    let text = String::from_utf8_lossy(&raw);
    let entry = match root_entry(&text, mount_point) {
        Some(e) => e,
        None => return Ok(false),
    };
    patch_root_owner(img, entry)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::erofs::writer::{write_image, WriterOptions};
    use crate::fstree::Tree;

    fn scan_tree(dir: &Path) -> Tree {
        let sopts = crate::fstree::ScanOptions {
            mount_point: "/vendor".to_string(),
            fs_config: None,
            file_contexts: None,
            timestamp: Some(1_700_000_000),
            preserve_mtime: false,
            all_root: false,
            force_uid: None,
            force_gid: None,
            uid_offset: 0,
            gid_offset: 0,
            exclude_paths: Vec::new(),
            exclude_regex: Vec::new(),
        };
        crate::fstree::scan(dir, &sopts).unwrap().0
    }

    #[test]
    fn root_entry_accepts_all_root_keys() {
        // Mount-specific entry wins over the generic one.
        let cfg = "/ 0 1000 0750\nvendor/ 0 2000 0755\n";
        assert_eq!(
            root_entry(cfg, "/vendor"),
            Some(FsConfigEntry {
                uid: 0,
                gid: 2000,
                mode: 0o755
            })
        );
        // `""` (leading whitespace, three fields), `"/"`, `"vendor/"`,
        // `"/vendor"` all describe the same inode.
        assert_eq!(root_entry(" 0 2000 0755\n", "/vendor").unwrap().gid, 2000);
        assert_eq!(root_entry("/ 0 2000 0755\n", "/vendor").unwrap().gid, 2000);
        assert_eq!(root_entry("vendor/ 0 2000 0755\n", "/vendor").unwrap().gid, 2000);
        assert_eq!(root_entry("/vendor 0 2000 0755\n", "/vendor").unwrap().gid, 2000);
        assert_eq!(root_entry("/ 0 2000 0755\n", "/").unwrap().gid, 2000);
        // No root key at all.
        assert!(root_entry("system/bin 0 2000 0755\n", "/vendor").is_none());
        // Comments and blank lines are ignored.
        assert!(root_entry("# c\n\n", "/vendor").is_none());
    }

    #[test]
    fn root_inode_takes_fs_config_owner() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir_all(src.join("etc")).unwrap();
        std::fs::write(src.join("etc/hello.txt"), b"hello erofs").unwrap();

        let mut tree = scan_tree(&src);
        let root = tree.walk()[0];
        // The scanner leaves the root node at the source directory's
        // owner (0/0 for a root checkout): the reported bug.
        tree.nodes[root].uid = 0;
        tree.nodes[root].gid = 0;

        let img = tmp.path().join("out.img");
        let o = WriterOptions {
            build_time: 1_700_000_000,
            ..WriterOptions::default()
        };
        write_image(&tree, &img, &o).unwrap();
        let (uid, gid, mode) = root_inode_owner(&img).unwrap();
        assert_eq!((uid, gid), (0, 0));
        assert_eq!(mode & 0o170000, 0o040000);

        let cfg = "/ 0 1000 0750\nvendor/ 0 2000 0755\n";
        let entry = root_entry(cfg, "/vendor").unwrap();

        let before = std::fs::read(&img).unwrap();
        patch_root_owner(&img, entry).unwrap();
        let after = std::fs::read(&img).unwrap();
        assert_eq!(before.len(), after.len());

        // Only the root inode (first inode of the metadata block) may
        // change; every file, dirent and the superblock stay intact.
        let changed: Vec<usize> = before
            .iter()
            .zip(after.iter())
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(i, _)| i)
            .collect();
        assert!(!changed.is_empty());
        for i in &changed {
            assert!(
                *i >= 4096 && *i < 4096 + 64,
                "unexpected byte change at offset {i}"
            );
        }

        let (uid, gid, mode) = root_inode_owner(&img).unwrap();
        assert_eq!((uid, gid), (0, 2000));
        assert_eq!(mode & 0o170000, 0o040000);
        assert_eq!(mode & 0o7777, 0o755);

        // The image still reads and extracts.
        let out = tmp.path().join("out");
        std::fs::create_dir_all(&out).unwrap();
        crate::erofs::extract::extract(&img, &out).unwrap();
        let got = std::fs::read(out.join("out/etc/hello.txt")).unwrap();
        assert_eq!(got, b"hello erofs");
    }

    #[test]
    fn root_owner_from_fs_config_file() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = tmp.path().join("fs_config");
        std::fs::write(
            &cfg,
            "# comment\n/vendor 0 0 0755\n/ 0 2000 0755\nvendor/ 0 2000 0755\n",
        )
        .unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("sub/a.txt"), b"a").unwrap();
        let tree = scan_tree(&src);
        let img = tmp.path().join("out.img");
        let o = WriterOptions {
            build_time: 1_700_000_000,
            ..WriterOptions::default()
        };
        write_image(&tree, &img, &o).unwrap();

        assert!(apply_root_owner_from_fs_config(&img, &cfg, "/vendor").unwrap());
        let (uid, gid, mode) = root_inode_owner(&img).unwrap();
        assert_eq!((uid, gid), (0, 2000));
        assert_eq!(mode & 0o7777, 0o755);

        // No root entry: nothing to do, not an error.
        let empty = tmp.path().join("empty_fs_config");
        std::fs::write(&empty, "system/bin 0 2000 0755\n").unwrap();
        assert!(!apply_root_owner_from_fs_config(&img, &empty, "/vendor").unwrap());
        let (uid, gid, _) = root_inode_owner(&img).unwrap();
        assert_eq!((uid, gid), (0, 2000));
    }
}
