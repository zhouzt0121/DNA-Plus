//! Newc (`070701`/`070702`) cpio archive support.
//!
//! This is a port of magiskboot's `cpio.cpp` with DNA changes:
//! no padding of the archive to 512 bytes, names normalised by
//! stripping leading `./` and `/`, inode numbers starting at 300000,
//! `mtime`/`dev`/`rdev`/`nlink` fixed as in magiskboot, and
//! `force_root` zeroing uid/gid on dump.
//!
//! ## DNA extension: `<dir>.cpio_meta` sidecar
//!
//! Unpacking as non-root (or on Windows) loses owners, device nodes
//! and exact modes. To make unpack -> repack lossless, [`Cpio::extract_to`]
//! always writes a sidecar file `<dir>.cpio_meta` next to the extracted
//! directory (i.e. the directory path with `.cpio_meta` appended).
//! [`Cpio::load_dir`] reads it back if present.
//!
//! Each line is:
//!
//! ```text
//! <mode octal> <uid> <gid> <rdev hex> <path>
//! ```
//!
//! `mode` includes the `S_IFMT` bits. All entries are written, sorted
//! by path, including entries that could not be created on disk
//! (char/block devices, fifos). On load, each line overrides the
//! scanned attributes for that path and adds entries that are missing
//! from the scanned tree (e.g. device nodes). `rdev` is parsed but
//! currently always written as `0`, matching the on-disk newc header
//! written by magiskboot/DNA (`rdevmajor`/`rdevminor` are 0).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::{DnaError, Result};

const S_IFMT: u32 = 0o170000;
const S_IFDIR: u32 = 0o040000;
const S_IFREG: u32 = 0o100000;
const S_IFLNK: u32 = 0o120000;
const S_IFCHR: u32 = 0o020000;
const S_IFBLK: u32 = 0o060000;
const S_IFIFO: u32 = 0o010000;

const HEADER_LEN: usize = 110;
const TRAILER: &str = "TRAILER!!!";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CpioEntry {
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Cpio {
    pub entries: BTreeMap<String, CpioEntry>,
    pub force_root: bool,
}

fn normalize_name(name: &str) -> String {
    let mut s = name;
    loop {
        if let Some(rest) = s.strip_prefix("./") {
            s = rest;
        } else if let Some(rest) = s.strip_prefix('/') {
            s = rest;
        } else {
            break;
        }
    }
    // Strip a trailing slash (except that this leaves "" for "/").
    while s.len() > 1 && s.ends_with('/') {
        s = &s[..s.len() - 1];
    }
    if s == "/" {
        s = "";
    }
    s.to_string()
}

fn perm_with_type(mode: u32, ty: u32) -> u32 {
    if mode & S_IFMT != 0 {
        mode
    } else {
        ty | (mode & 0o7777)
    }
}

fn align4(pos: usize) -> usize {
    (pos + 3) & !3
}

fn pad_to_4(buf: &mut Vec<u8>) {
    while buf.len() % 4 != 0 {
        buf.push(0);
    }
}

fn meta_path(dir: &Path) -> PathBuf {
    let mut s = dir.as_os_str().to_os_string();
    // Trim trailing separators so "out/" maps to "out.cpio_meta",
    // not "out/.cpio_meta".
    let trimmed = {
        let st = s.to_string_lossy();
        let t = st.trim_end_matches(|c| c == '/' || c == '\\');
        t.to_string()
    };
    if trimmed.is_empty() {
        s.push(".cpio_meta");
        PathBuf::from(s)
    } else if trimmed.len() != dir.as_os_str().len() {
        PathBuf::from(format!("{}.cpio_meta", trimmed))
    } else {
        s.push(".cpio_meta");
        PathBuf::from(s)
    }
}

fn parse_hex8(field: &[u8]) -> Result<u32> {
    let s = String::from_utf8_lossy(field);
    let s = s.trim();
    if s.is_empty() {
        return Ok(0);
    }
    u32::from_str_radix(s, 16)
        .map_err(|_| DnaError::format(format!("bad cpio header: invalid hex field {:?}", s)))
}

fn find_next_magic(buf: &[u8], from: usize) -> Option<usize> {
    if from >= buf.len() {
        return None;
    }
    let mut i = from;
    while i + 6 <= buf.len() {
        if &buf[i..i + 6] == b"070701" || &buf[i..i + 6] == b"070702" {
            return Some(i);
        }
        i += 1;
    }
    None
}

#[cfg(unix)]
fn set_permissions(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o7777));
}

#[cfg(not(unix))]
fn set_permissions(_path: &Path, _mode: u32) {}

impl Cpio {
    pub fn new() -> Self {
        Cpio {
            entries: BTreeMap::new(),
            force_root: false,
        }
    }

    pub fn load_file(p: &Path) -> Result<Cpio> {
        let buf = fs::read(p)?;
        Self::load_bytes(&buf)
    }

    pub fn load_bytes(buf: &[u8]) -> Result<Cpio> {
        let mut cpio = Cpio::new();
        let mut pos: usize = 0;
        while pos < buf.len() {
            if buf.len() - pos < HEADER_LEN {
                if buf[pos..].iter().all(|&b| b == 0) {
                    break;
                }
                return Err(DnaError::format("bad cpio header: truncated header"));
            }
            let magic = &buf[pos..pos + 6];
            if magic != b"070701" && magic != b"070702" {
                return Err(DnaError::format("bad cpio header"));
            }
            let hdr = &buf[pos..pos + HEADER_LEN];
            // Field offsets within the 110-byte header:
            // 6 magic, 8 ino, 8 mode, 8 uid, 8 gid, 8 nlink, 8 mtime,
            // 8 filesize, 8 devmajor, 8 devminor, 8 rdevmajor,
            // 8 rdevminor, 8 namesize, 8 check.
            let mode = parse_hex8(&hdr[14..22])?;
            let uid = parse_hex8(&hdr[22..30])?;
            let gid = parse_hex8(&hdr[30..38])?;
            let filesize = parse_hex8(&hdr[54..62])? as usize;
            let namesize = parse_hex8(&hdr[94..102])? as usize;
            if namesize == 0 {
                return Err(DnaError::format("bad cpio header: zero namesize"));
            }
            pos += HEADER_LEN;
            if pos + namesize > buf.len() {
                return Err(DnaError::format("bad cpio header: truncated name"));
            }
            let raw_name = &buf[pos..pos + namesize.saturating_sub(1).min(namesize)];
            let raw_name = if namesize > 0 {
                &buf[pos..pos + namesize - 1]
            } else {
                raw_name
            };
            let name_raw = String::from_utf8_lossy(raw_name).into_owned();
            pos = align4(pos + namesize);

            if pos + filesize > buf.len() {
                return Err(DnaError::format("bad cpio header: truncated data"));
            }
            let data_start = pos;
            pos = align4(pos + filesize);

            if name_raw == TRAILER {
                // Concatenated archives: resume at the next header.
                match find_next_magic(buf, pos) {
                    Some(next) => {
                        pos = next;
                        continue;
                    }
                    None => break,
                }
            }
            if name_raw == "." || name_raw == ".." {
                continue;
            }
            let name = normalize_name(&name_raw);
            if name.is_empty() || name == "." || name == ".." {
                continue;
            }
            let data = buf[data_start..data_start + filesize].to_vec();
            cpio.entries.insert(
                name,
                CpioEntry {
                    mode,
                    uid,
                    gid,
                    data,
                },
            );
        }
        Ok(cpio)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        let mut inode: u32 = 300000;
        for (name, e) in &self.entries {
            let uid = if self.force_root { 0 } else { e.uid };
            let gid = if self.force_root { 0 } else { e.gid };
            let is_dir = e.mode & S_IFMT == S_IFDIR;
            let filesize: u32 = if is_dir { 0 } else { e.data.len() as u32 };
            let namesize = (name.len() + 1) as u32;
            let header = format!(
                "070701{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}",
                inode, e.mode, uid, gid, 1, 0, filesize, 0, 0, 0, 0, namesize, 0
            );
            inode += 1;
            out.extend_from_slice(header.as_bytes());
            debug_assert_eq!(header.len(), HEADER_LEN);
            out.extend_from_slice(name.as_bytes());
            out.push(0);
            pad_to_4(&mut out);
            if filesize > 0 {
                out.extend_from_slice(&e.data);
                pad_to_4(&mut out);
            }
        }
        let header = format!(
            "070701{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}",
            inode, 0o755, 0, 0, 1, 0, 0, 0, 0, 0, 0, 11, 0
        );
        out.extend_from_slice(header.as_bytes());
        out.extend_from_slice(b"TRAILER!!!\0");
        pad_to_4(&mut out);
        out
    }

    pub fn dump(&self, p: &Path) -> Result<()> {
        fs::write(p, self.to_bytes())?;
        Ok(())
    }

    pub fn insert(&mut self, name: impl Into<String>, entry: CpioEntry) {
        let name = normalize_name(&name.into());
        if name.is_empty() {
            return;
        }
        self.entries.insert(name, entry);
    }

    pub fn add(&mut self, mode: u32, name: &str, file: &Path) -> Result<()> {
        let data = fs::read(file)?;
        let name = normalize_name(name);
        if name.is_empty() {
            return Err(DnaError::invalid("cpio add: empty name"));
        }
        self.entries.insert(
            name,
            CpioEntry {
                mode: perm_with_type(mode, S_IFREG),
                uid: 0,
                gid: 0,
                data,
            },
        );
        Ok(())
    }

    pub fn mkdir(&mut self, mode: u32, name: &str) {
        let name = normalize_name(name);
        if name.is_empty() {
            return;
        }
        self.entries.insert(
            name,
            CpioEntry {
                mode: perm_with_type(mode, S_IFDIR),
                uid: 0,
                gid: 0,
                data: Vec::new(),
            },
        );
    }

    pub fn ln(&mut self, target: &str, name: &str) {
        let name = normalize_name(name);
        if name.is_empty() {
            return;
        }
        self.entries.insert(
            name,
            CpioEntry {
                mode: S_IFLNK | 0o777,
                uid: 0,
                gid: 0,
                data: target.as_bytes().to_vec(),
            },
        );
    }

    pub fn rm(&mut self, name: &str, recursive: bool) -> bool {
        let name = normalize_name(name);
        if name.is_empty() {
            return false;
        }
        let mut removed = false;
        if recursive {
            let prefix = format!("{}/", name);
            let keys: Vec<String> = self
                .entries
                .keys()
                .filter(|k| *k == &name || k.starts_with(&prefix))
                .cloned()
                .collect();
            for k in keys {
                self.entries.remove(&k);
                removed = true;
            }
        } else if self.entries.remove(&name).is_some() {
            removed = true;
        }
        removed
    }

    pub fn extract_to(&self, dir: &Path) -> Result<()> {
        fs::create_dir_all(dir)?;
        let mut dir_perms: Vec<(PathBuf, u32)> = Vec::new();
        for (name, e) in &self.entries {
            let name = normalize_name(name);
            if name.is_empty() || name == "." || name == ".." {
                continue;
            }
            // Refuse to escape the destination directory.
            if Path::new(&name)
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
            {
                continue;
            }
            let dest = dir.join(&name);
            let ty = e.mode & S_IFMT;
            // Remove any pre-existing file/symlink/dir at dest.
            if let Ok(md) = fs::symlink_metadata(&dest) {
                if md.is_dir() && !md.file_type().is_symlink() {
                    let _ = fs::remove_dir_all(&dest);
                } else {
                    let _ = fs::remove_file(&dest);
                }
            }
            if ty == S_IFDIR {
                fs::create_dir_all(&dest)?;
                dir_perms.push((dest, e.mode & 0o7777));
            } else if ty == S_IFREG {
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&dest, &e.data)?;
                set_permissions(&dest, e.mode);
            } else if ty == S_IFLNK {
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent)?;
                }
                let target = String::from_utf8_lossy(&e.data).into_owned();
                #[cfg(unix)]
                {
                    std::os::unix::fs::symlink(&target, &dest)?;
                }
                #[cfg(not(unix))]
                {
                    fs::write(&dest, target.as_bytes())?;
                }
            } else {
                // Char/block devices, fifos, sockets: cannot be created
                // without root. Skipped on disk; recorded in the meta
                // sidecar below so repacking restores them.
                let _ = (S_IFCHR, S_IFBLK, S_IFIFO);
                continue;
            }
        }
        // Apply directory permissions last, deepest first, so a
        // read-only directory does not block creating its children.
        dir_perms.sort_by(|a, b| b.0.components().count().cmp(&a.0.components().count()));
        for (p, m) in &dir_perms {
            set_permissions(p, *m);
        }
        // Always write the meta sidecar next to the extracted dir.
        let mp = meta_path(dir);
        if let Some(parent) = mp.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        let mut text = String::new();
        for (name, e) in &self.entries {
            let uid = if self.force_root { 0 } else { e.uid };
            let gid = if self.force_root { 0 } else { e.gid };
            text.push_str(&format!("{:o} {} {} {:x} {}\n", e.mode, uid, gid, 0u32, name));
        }
        fs::write(&mp, text)?;
        Ok(())
    }

    pub fn load_dir(dir: &Path) -> Result<Cpio> {
        if !dir.exists() {
            return Err(DnaError::invalid(format!(
                "cpio load_dir: directory does not exist: {}",
                dir.display()
            )));
        }
        let mut cpio = Cpio::new();
        Self::scan_dir(dir, "", &mut cpio)?;
        // Apply the optional `<dir>.cpio_meta` sidecar.
        let mp = meta_path(dir);
        if let Ok(text) = fs::read_to_string(&mp) {
            for line in text.lines() {
                let line = line.trim_end();
                if line.is_empty() {
                    continue;
                }
                // <mode octal> <uid> <gid> <rdev hex> <path>
                let mut parts = line.splitn(5, ' ');
                let (Some(mode_s), Some(uid_s), Some(gid_s), Some(rdev_s), Some(path_s)) = (
                    parts.next(),
                    parts.next(),
                    parts.next(),
                    parts.next(),
                    parts.next(),
                ) else {
                    continue;
                };
                let Ok(mode) = u32::from_str_radix(mode_s.trim(), 8) else {
                    continue;
                };
                let uid: u32 = uid_s.trim().parse().unwrap_or(0);
                let gid: u32 = gid_s.trim().parse().unwrap_or(0);
                let _rdev = u32::from_str_radix(rdev_s.trim(), 16).unwrap_or(0);
                let path = normalize_name(path_s.trim());
                if path.is_empty() {
                    continue;
                }
                match cpio.entries.get_mut(&path) {
                    Some(entry) => {
                        entry.mode = mode;
                        entry.uid = uid;
                        entry.gid = gid;
                    }
                    None => {
                        cpio.entries.insert(
                            path,
                            CpioEntry {
                                mode,
                                uid,
                                gid,
                                data: Vec::new(),
                            },
                        );
                    }
                }
            }
        }
        Ok(cpio)
    }

    fn scan_dir(root: &Path, rel: &str, cpio: &mut Cpio) -> Result<()> {
        let abs = if rel.is_empty() {
            root.to_path_buf()
        } else {
            root.join(rel)
        };
        let rd = match fs::read_dir(&abs) {
            Ok(rd) => rd,
            Err(_) => return Ok(()),
        };
        let mut names: Vec<String> = Vec::new();
        for entry in rd.flatten() {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        for n in names {
            if n == "." || n == ".." {
                continue;
            }
            let child_rel = if rel.is_empty() {
                n.clone()
            } else {
                format!("{}/{}", rel, n)
            };
            let child_abs = root.join(&child_rel);
            let md = match fs::symlink_metadata(&child_abs) {
                Ok(m) => m,
                Err(_) => continue,
            };
            let ft = md.file_type();
            #[cfg(unix)]
            let (mode, uid, gid) = {
                use std::os::unix::fs::MetadataExt;
                (md.mode(), md.uid(), md.gid())
            };
            #[cfg(not(unix))]
            let (mode, uid, gid) = {
                let m = if ft.is_dir() {
                    S_IFDIR | 0o755
                } else if ft.is_symlink() {
                    S_IFLNK | 0o777
                } else {
                    S_IFREG | 0o644
                };
                (m, 0u32, 0u32)
            };
            if ft.is_dir() {
                cpio.entries.insert(
                    child_rel.clone(),
                    CpioEntry {
                        mode,
                        uid,
                        gid,
                        data: Vec::new(),
                    },
                );
                Self::scan_dir(root, &child_rel, cpio)?;
            } else if ft.is_symlink() {
                match fs::read_link(&child_abs) {
                    Ok(target) => {
                        cpio.entries.insert(
                            child_rel,
                            CpioEntry {
                                mode,
                                uid,
                                gid,
                                data: target.to_string_lossy().into_owned().into_bytes(),
                            },
                        );
                    }
                    Err(_) => continue,
                }
            } else if ft.is_file() {
                let data = match fs::read(&child_abs) {
                    Ok(d) => d,
                    Err(_) => continue,
                };
                cpio.entries.insert(
                    child_rel,
                    CpioEntry {
                        mode,
                        uid,
                        gid,
                        data,
                    },
                );
            } else {
                // Char/block devices, fifos, sockets: record type,
                // owners and mode; they carry no data.
                cpio.entries.insert(
                    child_rel,
                    CpioEntry {
                        mode,
                        uid,
                        gid,
                        data: Vec::new(),
                    },
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Cpio {
        let mut c = Cpio::new();
        c.entries.insert(
            "dev".to_string(),
            CpioEntry {
                mode: 0o40755,
                uid: 1000,
                gid: 1000,
                data: vec![],
            },
        );
        c.entries.insert(
            "dev/null".to_string(),
            CpioEntry {
                mode: 0o20600,
                uid: 1000,
                gid: 1000,
                data: vec![],
            },
        );
        c.entries.insert(
            "etc".to_string(),
            CpioEntry {
                mode: 0o40755,
                uid: 1000,
                gid: 1001,
                data: vec![],
            },
        );
        c.entries.insert(
            "etc/init".to_string(),
            CpioEntry {
                mode: 0o100755,
                uid: 1000,
                gid: 1001,
                data: b"#!/bin/sh\n".to_vec(),
            },
        );
        c.entries.insert(
            "link".to_string(),
            CpioEntry {
                mode: 0o120777,
                uid: 1000,
                gid: 1001,
                data: b"etc/init".to_vec(),
            },
        );
        c
    }

    #[test]
    fn round_trip_bytes() {
        let c = sample();
        let bytes = c.to_bytes();
        let back = Cpio::load_bytes(&bytes).unwrap();
        assert_eq!(back.entries, c.entries);
        assert_eq!(back.to_bytes(), bytes);
    }

    #[test]
    fn extract_then_load_dir_identical() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        let c = sample();
        let bytes = c.to_bytes();
        c.extract_to(&root).unwrap();
        // Meta sidecar lives next to the extracted directory.
        let mp = root.with_file_name("root.cpio_meta");
        assert!(mp.exists(), "meta sidecar missing");
        let reloaded = Cpio::load_dir(&root).unwrap();
        assert_eq!(reloaded.entries, c.entries);
        assert_eq!(reloaded.to_bytes(), bytes);
    }

    #[test]
    fn force_root_zeroes_owners() {
        let mut c = sample();
        c.force_root = true;
        let back = Cpio::load_bytes(&c.to_bytes()).unwrap();
        for e in back.entries.values() {
            assert_eq!(e.uid, 0);
            assert_eq!(e.gid, 0);
        }
    }

    #[test]
    fn dot_slash_prefix_normalised() {
        let mut c = Cpio::new();
        c.entries.insert(
            "./hello".to_string(),
            CpioEntry {
                mode: 0o100644,
                uid: 0,
                gid: 0,
                data: b"hi".to_vec(),
            },
        );
        c.entries.insert(
            "/abs".to_string(),
            CpioEntry {
                mode: 0o100644,
                uid: 0,
                gid: 0,
                data: b"yo".to_vec(),
            },
        );
        let back = Cpio::load_bytes(&c.to_bytes()).unwrap();
        assert!(back.entries.contains_key("hello"));
        assert!(back.entries.contains_key("abs"));
        assert!(!back.entries.contains_key("./hello"));
        assert!(!back.entries.contains_key("/abs"));
    }

    #[test]
    fn helpers_and_rm() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("src.txt");
        fs::write(&f, b"data").unwrap();
        let mut c = Cpio::new();
        c.mkdir(0o755, "a");
        c.add(0o644, "a/src.txt", &f).unwrap();
        c.ln("a/src.txt", "link");
        assert_eq!(c.entries["a"].mode, 0o40755);
        assert_eq!(c.entries["a/src.txt"].mode, 0o100644);
        assert_eq!(c.entries["link"].mode & S_IFMT, S_IFLNK);
        assert!(c.rm("a", false));
        assert!(c.entries.contains_key("a/src.txt"));
        assert!(c.rm("a", true));
        assert!(!c.entries.contains_key("a/src.txt"));
        assert!(!c.rm("missing", true));
    }
}
