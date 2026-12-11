//! Faithful Rust port of the original `fspatch.cpp`.
//!
//! `fs_config` lines are kept as strings verbatim (no numeric conversion),
//! missing entries get defaults, existing entries are never pruned.

use crate::{DnaError, Result};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsEntry {
    pub path: String,
    pub uid: String,
    pub gid: String,
    pub mode: String,
    pub capabilities: Option<String>,
}

/// Parse one `fs_config` line. Lines starting with a space denote the
/// root directory (a `/` is prepended, mirroring the C++).
pub fn parse_line(raw: &str) -> Option<FsEntry> {
    if raw.is_empty() {
        return None;
    }
    let line: String = if raw.starts_with(' ') {
        let mut s = String::with_capacity(raw.len() + 1);
        s.push('/');
        s.push_str(raw);
        s
    } else {
        raw.to_string()
    };
    let tokens: Vec<&str> = line.split_whitespace().collect();
    if tokens.len() < 4 {
        return None;
    }
    let path = tokens[0].strip_prefix('/').unwrap_or(tokens[0]).to_string();
    Some(FsEntry {
        path,
        uid: tokens[1].to_string(),
        gid: tokens[2].to_string(),
        mode: tokens[3].to_string(),
        capabilities: if tokens.len() > 4 {
            Some(tokens[4].to_string())
        } else {
            None
        },
    })
}

/// True only when a path *component* is exactly `bin`, `sbin` or `xbin`.
pub fn has_bin_component(path: &str) -> bool {
    path.split('/')
        .any(|part| part == "bin" || part == "sbin" || part == "xbin")
}

/// Absolute + lexically normalised path, without resolving symlinks
/// (unlike `canonicalize`).
fn absolute_normalize(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(path)
    };
    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            _ => out.push(comp.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push("/");
    }
    out
}

fn scan_fs(file: &Path) -> Vec<FsEntry> {
    let f = match File::open(file) {
        Ok(f) => f,
        Err(_) => {
            eprintln!("error: cannot open {}", file.display());
            return Vec::new();
        }
    };
    let mut entries = Vec::new();
    for line in BufReader::new(f).lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) => {
                eprintln!("warning: {}", e);
                continue;
            }
        };
        if line.is_empty() {
            continue;
        }
        match parse_line(&line) {
            Some(e) => entries.push(e),
            None => eprintln!("warning: ill-formed line: {}", line),
        }
    }
    entries
}

fn scan_fs_dir(folder: &Path) -> Vec<String> {
    let root = absolute_normalize(folder);
    let base = root
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    let mut out = Vec::new();
    out.push("/".to_string());
    if !base.is_empty() {
        out.push(base.clone());
    }

    fn walk(dir: &Path, root: &Path, base: &str, out: &mut Vec<String>) {
        let rd = match fs::read_dir(dir) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("warning: {}", e);
                return;
            }
        };
        let mut entries: Vec<fs::DirEntry> = Vec::new();
        for ent in rd {
            match ent {
                Ok(e) => entries.push(e),
                Err(e) => eprintln!("warning: {}", e),
            }
        }
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let p = entry.path();
            if let Ok(rel) = p.strip_prefix(root) {
                let rel_str = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                if base.is_empty() {
                    out.push(rel_str);
                } else {
                    out.push(format!("{}/{}", base, rel_str));
                }
            }
            // Do not follow symlinks (DirEntry::file_type does not follow).
            let descend = match entry.file_type() {
                Ok(ft) => ft.is_dir() && !ft.is_symlink(),
                Err(e) => {
                    eprintln!("warning: {}", e);
                    false
                }
            };
            if descend {
                walk(&p, root, base, out);
            }
        }
    }

    walk(&root, &root, &base, &mut out);
    out
}

/// Patch `fs_config` in place for the tree under `dir`.
/// Returns the number of entries added.
pub fn fspatch(dir: &Path, fs_config: &Path) -> Result<usize> {
    // Original entries: later duplicates overwrite earlier ones (dict semantics).
    let mut orig: HashMap<String, FsEntry> = HashMap::new();
    for e in scan_fs(fs_config) {
        orig.insert(e.path.clone(), e);
    }

    let paths = scan_fs_dir(dir);
    let parent = absolute_normalize(dir)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("/"));

    let mut result: Vec<FsEntry> = orig.values().cloned().collect();
    let mut added: usize = 0;

    for p in &paths {
        let key = p.strip_prefix('/').unwrap_or(p).to_string();
        if orig.contains_key(&key) {
            continue;
        }
        let mut e = FsEntry {
            path: key.clone(),
            uid: "0".to_string(),
            gid: "0".to_string(),
            mode: "0755".to_string(),
            capabilities: None,
        };
        if key.is_empty() {
            // root
            result.push(e);
            added += 1;
            continue;
        }
        let actual = parent.join(&key);
        let md = fs::metadata(&actual);
        if md.as_ref().map(|m| m.is_dir()).unwrap_or(false) {
            e.uid = "0".into();
            e.gid = "0".into();
            e.mode = "0755".into();
        } else if md.as_ref().map(|m| m.is_file()).unwrap_or(false) {
            let is_bin = has_bin_component(&key);
            e.uid = "0".into();
            e.gid = if is_bin { "2000".into() } else { "0".into() };
            e.mode = if is_bin { "0755".into() } else { "0644".into() };
        } else {
            e.uid = "0".into();
            e.gid = "0".into();
            e.mode = "0644".into();
        }
        result.push(e);
        added += 1;
    }

    result.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));

    let file = match File::create(fs_config) {
        Ok(f) => f,
        Err(_) => {
            eprintln!("error: cannot write {}", fs_config.display());
            return Err(DnaError::other(format!(
                "error: cannot write {}",
                fs_config.display()
            )));
        }
    };
    let mut w = BufWriter::new(file);
    for e in &result {
        let display = if e.path.is_empty() { "/" } else { &e.path };
        if let Some(cap) = &e.capabilities {
            writeln!(w, "{} {} {} {} {}", display, e.uid, e.gid, e.mode, cap)?;
        } else {
            writeln!(w, "{} {} {} {}", display, e.uid, e.gid, e.mode)?;
        }
    }
    if let Err(e) = w.flush() {
        eprintln!("error: cannot write {}", fs_config.display());
        return Err(e.into());
    }
    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn parse_line_basic_and_capabilities() {
        let e = parse_line("system/bin/sh 0 2000 0755 capabilities=0x2000").unwrap();
        assert_eq!(e.path, "system/bin/sh");
        assert_eq!(e.uid, "0");
        assert_eq!(e.gid, "2000");
        assert_eq!(e.mode, "0755");
        assert_eq!(e.capabilities.as_deref(), Some("capabilities=0x2000"));

        let e = parse_line("/odm/etc 0 0 0755 0x2000 selabel=u:object_r:x").unwrap();
        assert_eq!(e.path, "odm/etc");
        assert_eq!(e.capabilities.as_deref(), Some("0x2000"));

        let e = parse_line("a/b 0 0 0644").unwrap();
        assert_eq!(e.capabilities, None);
    }

    #[test]
    fn parse_line_leading_space_root() {
        let e = parse_line(" 0 0 0755").unwrap();
        assert_eq!(e.path, "");
        assert_eq!(e.uid, "0");
        assert_eq!(e.mode, "0755");
        assert!(parse_line("").is_none());
        assert!(parse_line("only two").is_none());
    }

    #[test]
    fn bin_component() {
        assert!(has_bin_component("system/bin/sh"));
        assert!(!has_bin_component("system/binary/x"));
        assert!(has_bin_component("sbin/init"));
        assert!(has_bin_component("a/xbin/y"));
        assert!(!has_bin_component("a/sbin_data/y"));
    }

    #[test]
    fn full_fspatch_tempdir() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("rootfs");
        fs::create_dir_all(root.join("system/bin")).unwrap();
        fs::create_dir_all(root.join("system/etc")).unwrap();
        fs::write(root.join("system/bin/sh"), "#!/bin/sh\n").unwrap();
        fs::write(root.join("system/bin/tool"), "tool\n").unwrap();
        fs::write(root.join("system/etc/file.txt"), "hi\n").unwrap();
        fs::write(root.join("system/etc/custom.txt"), "c\n").unwrap();

        let cfg = tmp.path().join("fs_config");
        fs::write(
            &cfg,
            "/rootfs/system/bin/sh 0 2000 0755 capabilities=0x2000\n\
             rootfs/system/etc/custom.txt 123 456 0600\n\
             nonexistent/path 7 8 0644\n\
             \x20 0 0 0750\n",
        )
        .unwrap();

        let added = fspatch(&root, &cfg).unwrap();
        let content = fs::read_to_string(&cfg).unwrap();
        let lines: Vec<&str> = content.lines().collect();

        // Root line kept verbatim (custom mode), written as "/".
        assert!(lines.contains(&"/ 0 0 0750"), "lines: {:?}", lines);
        // Existing entries kept verbatim.
        assert!(lines.contains(&"rootfs/system/bin/sh 0 2000 0755 capabilities=0x2000"));
        assert!(lines.contains(&"rootfs/system/etc/custom.txt 123 456 0600"));
        assert!(lines.contains(&"nonexistent/path 7 8 0644"));
        // New directory.
        assert!(lines.contains(&"rootfs/system 0 0 0755"), "lines: {:?}", lines);
        assert!(lines.contains(&"rootfs 0 0 0755"));
        // New file under bin.
        assert!(lines.contains(&"rootfs/system/bin/tool 0 2000 0755"));
        // Other new file.
        assert!(lines.contains(&"rootfs/system/etc/file.txt 0 0 0644"));
        // rootfs, system, system/bin, system/bin/tool, system/etc, system/etc/file.txt
        assert_eq!(added, 6);
        // Sorted by path (byte order); empty (root) sorts first.
        assert_eq!(lines[0], "/ 0 0 0750");
    }
}
