//! Shared source-tree scanner for the image builders (`mkerofs` / `mke2fs`).
//!
//! Walks a host directory (without following symlinks) and produces a
//! [`Tree`] of [`Node`]s with Android fs_config / SELinux semantics:
//! uid/gid/mode (and capabilities) may be overridden by a canned
//! fs_config file, SELinux labels come from a file_contexts file, and
//! uid/gid offsets / forced ids / a fixed timestamp can be applied.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use regex::Regex;

use crate::fsmeta::{self, CannedFsConfig, FileContexts};
use crate::{DnaError, Result};

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File,
    Symlink(Vec<u8> /*target*/),
    CharDev(u64 /*rdev*/),
    BlockDev(u64),
    Fifo,
    Socket,
}

#[derive(Debug, Clone)]
pub struct Node {
    pub name: Vec<u8>,
    pub path: String,
    pub kind: Kind,
    pub mode: u32, // permission bits only (07777)
    pub uid: u32,
    pub gid: u32,
    pub mtime: u64,
    pub mtime_nsec: u32,
    pub size: u64,
    pub src: Option<PathBuf>,
    pub xattrs: Vec<(String, Vec<u8>)>,
    pub children: Vec<usize>,
    pub parent: usize,
    pub link_target: Option<usize>,
    pub nlink: u32,
    pub data: Option<Vec<u8>>,
}

impl Node {
    fn blank(name: Vec<u8>, path: String, kind: Kind, parent: usize) -> Self {
        Node {
            name,
            path,
            kind,
            mode: 0,
            uid: 0,
            gid: 0,
            mtime: 0,
            mtime_nsec: 0,
            size: 0,
            src: None,
            xattrs: Vec::new(),
            children: Vec::new(),
            parent,
            link_target: None,
            nlink: 1,
            data: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Tree {
    pub nodes: Vec<Node>,
}

impl Tree {
    pub fn root(&self) -> &Node {
        &self.nodes[0]
    }

    /// Pre-order traversal; children are visited in name order
    /// (children lists are already sorted by name bytes).
    pub fn walk(&self) -> Vec<usize> {
        let mut out = Vec::with_capacity(self.nodes.len());
        if self.nodes.is_empty() {
            return out;
        }
        let mut stack = vec![0usize];
        while let Some(i) = stack.pop() {
            out.push(i);
            let children = &self.nodes[i].children;
            for &c in children.iter().rev() {
                stack.push(c);
            }
        }
        out
    }

    pub fn full_type_mode(&self, i: usize) -> u32 {
        let n = &self.nodes[i];
        let ty = match n.kind {
            Kind::Dir => 0o040000,
            Kind::File => 0o100000,
            Kind::Symlink(_) => 0o120000,
            Kind::CharDev(_) => 0o020000,
            Kind::BlockDev(_) => 0o060000,
            Kind::Fifo => 0o010000,
            Kind::Socket => 0o140000,
        };
        ty | n.mode
    }
}

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub mount_point: String,
    pub fs_config: Option<PathBuf>,
    pub file_contexts: Option<PathBuf>,
    pub timestamp: Option<u64>,
    pub preserve_mtime: bool,
    pub all_root: bool,
    pub force_uid: Option<u32>,
    pub force_gid: Option<u32>,
    pub uid_offset: u32,
    pub gid_offset: u32,
    pub exclude_paths: Vec<String>,
    pub exclude_regex: Vec<String>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        ScanOptions {
            mount_point: "/".to_string(),
            fs_config: None,
            file_contexts: None,
            timestamp: None,
            preserve_mtime: false,
            all_root: false,
            force_uid: None,
            force_gid: None,
            uid_offset: 0,
            gid_offset: 0,
            exclude_paths: Vec::new(),
            exclude_regex: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanReport {
    pub missing_fs_config: Vec<String>,
    pub missing_context: Vec<String>,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn name_bytes(p: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        return p.as_os_str().as_bytes().to_vec();
    }
    #[allow(unreachable_code)]
    p.as_os_str().to_string_lossy().into_owned().into_bytes()
}

fn type_bits(kind: &Kind) -> u32 {
    match kind {
        Kind::Dir => 0o040000,
        Kind::File => 0o100000,
        Kind::Symlink(_) => 0o120000,
        Kind::CharDev(_) => 0o020000,
        Kind::BlockDev(_) => 0o060000,
        Kind::Fifo => 0o010000,
        Kind::Socket => 0o140000,
    }
}

fn source_mtime(md: &std::fs::Metadata) -> (u64, u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let sec = md.mtime();
        let nsec = md.mtime_nsec().rem_euclid(1_000_000_000);
        let s = if sec < 0 { 0 } else { sec as u64 };
        return (s, nsec as u32);
    }
    #[allow(unreachable_code)]
    match md.modified() {
        Ok(t) => match t.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => (d.as_secs(), d.subsec_nanos()),
            Err(_) => (0, 0),
        },
        Err(_) => (0, 0),
    }
}

fn report_path(fs_path: &str) -> String {
    if fs_path.is_empty() {
        "/".to_string()
    } else {
        fs_path.to_string()
    }
}

/// Windows hard-link identity: `(volume_serial, file_index)` for files
/// with `nNumberOfLinks > 1`, else `None`. Std exposes no file-id on
/// Windows, so this is the one place FFI is required; it lets the
/// scanner dedupe hard-links on Windows exactly as it does via
/// `(dev, ino)` on Unix, instead of assigning separate inodes (which
/// broke ext4 hard-link round-trips: orig/linkcopy got different inos).
#[cfg(windows)]
fn windows_hardlink_key(path: &Path) -> Option<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    #[repr(C)]
    struct ByHandleFileInformation {
        file_attributes: u32,
        creation_time: [u32; 2],
        last_access_time: [u32; 2],
        last_write_time: [u32; 2],
        file_size_high: u32,
        file_size_low: u32,
        number_of_links: u32,
        file_index_high: u32,
        file_index_low: u32,
        volume_serial_number: u32,
    }
    extern "system" {
        fn GetFileInformationByHandle(
            handle: *mut std::ffi::c_void,
            info: *mut ByHandleFileInformation,
        ) -> i32;
    }
    let file = std::fs::File::open(path).ok()?;
    let handle = file.as_raw_handle() as *mut std::ffi::c_void;
    let mut info = ByHandleFileInformation {
        file_attributes: 0,
        creation_time: [0; 2],
        last_access_time: [0; 2],
        last_write_time: [0; 2],
        file_size_high: 0,
        file_size_low: 0,
        number_of_links: 0,
        file_index_high: 0,
        file_index_low: 0,
        volume_serial_number: 0,
    };
    let ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
    if ok == 0 || info.number_of_links <= 1 {
        return None;
    }
    let idx = ((info.file_index_high as u64) << 32) | info.file_index_low as u64;
    Some((info.volume_serial_number as u64, idx))
}

/// Compute `nlink` for every node in place:
/// dirs = 2 + direct subdirs, regular files = in-tree hard-link count,
/// everything else = 1.
fn compute_nlink(nodes: &mut [Node]) {
    // Count regular-file groups by their canonical (first) index.
    let mut counts: HashMap<usize, u32> = HashMap::new();
    for (i, n) in nodes.iter().enumerate() {
        if matches!(n.kind, Kind::File) {
            let canon = n.link_target.unwrap_or(i);
            *counts.entry(canon).or_insert(0) += 1;
        }
    }
    for i in 0..nodes.len() {
        let subdirs = nodes[i]
            .children
            .iter()
            .filter(|&&c| matches!(nodes[c].kind, Kind::Dir))
            .count() as u32;
        nodes[i].nlink = match nodes[i].kind {
            Kind::Dir => 2 + subdirs,
            Kind::File => {
                let canon = nodes[i].link_target.unwrap_or(i);
                counts.get(&canon).copied().unwrap_or(1)
            }
            _ => 1,
        };
    }
}

// ---------------------------------------------------------------------------
// Scanner
// ---------------------------------------------------------------------------

struct Scanner<'a> {
    opts: &'a ScanOptions,
    mp: String, // mount point trimmed of leading/trailing '/'
    fs_config: Option<CannedFsConfig>,
    contexts: Option<FileContexts>,
    exclude_paths: Vec<String>,
    exclude_regex: Vec<Regex>,
    report: ScanReport,
    seen_ino: HashMap<(u64, u64), usize>,
}

impl<'a> Scanner<'a> {
    fn is_excluded(&self, rel: &str) -> bool {
        for e in &self.exclude_paths {
            if rel == e.as_str() {
                return true;
            }
            if rel.len() > e.len() && rel.starts_with(e.as_str()) && rel.as_bytes()[e.len()] == b'/' {
                return true;
            }
        }
        self.exclude_regex.iter().any(|r| r.is_match(rel))
    }

    fn fs_path(&self, rel: &str) -> String {
        if rel.is_empty() {
            self.mp.clone()
        } else if self.mp.is_empty() {
            rel.to_string()
        } else {
            format!("{}/{}", self.mp, rel)
        }
    }

    /// Apply fs_config, file_contexts, id forcing/offsets and timestamp
    /// to a freshly built node. `fs_path` is the fs_config lookup path
    /// (for the root this is the trimmed mount point).
    fn apply_attrs(&self, node: &mut Node, fs_path: &str, src_mode: u32, src_mtime: (u64, u32)) {
        let _ = self.opts.preserve_mtime; // API-compat flag; mtimes always preserved unless -T

        // --- fs_config -------------------------------------------------
        let mut caps: u64 = 0;
        if let Some(cfg) = &self.fs_config {
            match cfg.lookup(fs_path) {
                Some((uid, gid, mode, c)) => {
                    node.uid = uid;
                    node.gid = gid;
                    node.mode = mode & 0o7777;
                    caps = c;
                }
                None => {
                    // Recorded by caller-visible mutable pass below via
                    // interior reporting is awkward; handled in scan()
                    // wrapper through `pending_missing` — see apply_attrs_mut.
                    let _ = report_path(fs_path);
                    node.mode = src_mode;
                    node.uid = 0;
                    node.gid = 0;
                }
            }
        } else {
            node.mode = src_mode;
            node.uid = 0;
            node.gid = 0;
        }
        if caps != 0 {
            node.xattrs
                .push(("security.capability".to_string(), fsmeta::build_capability(caps)));
        }

        // --- file_contexts ---------------------------------------------
        if let Some(ctx) = &self.contexts {
            let abs = if fs_path.is_empty() {
                "/".to_string()
            } else {
                format!("/{}", fs_path)
            };
            let full = type_bits(&node.kind) | node.mode;
            if let Some(label) = ctx.lookup(&abs, full) {
                let mut v = label.as_bytes().to_vec();
                v.push(0);
                node.xattrs.push(("security.selinux".to_string(), v));
            }
        }

        // --- id forcing / offsets --------------------------------------
        if self.opts.all_root {
            node.uid = 0;
            node.gid = 0;
        }
        if let Some(u) = self.opts.force_uid {
            node.uid = u;
        }
        if let Some(g) = self.opts.force_gid {
            node.gid = g;
        }
        node.uid = node.uid.wrapping_add(self.opts.uid_offset);
        node.gid = node.gid.wrapping_add(self.opts.gid_offset);

        // --- timestamp --------------------------------------------------
        if let Some(t) = self.opts.timestamp {
            node.mtime = t;
            node.mtime_nsec = 0;
        } else {
            node.mtime = src_mtime.0;
            node.mtime_nsec = src_mtime.1;
        }
    }

    fn apply_attrs_mut(
        &mut self,
        node: &mut Node,
        fs_path: &str,
        src_mode: u32,
        src_mtime: (u64, u32),
    ) {
        // Determine missing-report entries before applying (needs &self
        // lookups, then &mut report — sequential, no borrow conflict).
        let fs_missing = match &self.fs_config {
            Some(cfg) => cfg.lookup(fs_path).is_none(),
            None => false,
        };
        let ctx_missing = match &self.contexts {
            Some(ctx) => {
                // Mode after fs_config matters for the lookup; replicate
                // that decision here for the report.
                let mode = match &self.fs_config {
                    Some(cfg) => match cfg.lookup(fs_path) {
                        Some((_, _, m, _)) => m & 0o7777,
                        None => src_mode,
                    },
                    None => src_mode,
                };
                let abs = if fs_path.is_empty() {
                    "/".to_string()
                } else {
                    format!("/{}", fs_path)
                };
                let full = type_bits(&node.kind) | mode;
                ctx.lookup(&abs, full).is_none()
            }
            None => false,
        };
        if fs_missing {
            self.report.missing_fs_config.push(report_path(fs_path));
        }
        if ctx_missing {
            self.report.missing_context.push(report_path(fs_path));
        }
        self.apply_attrs(node, fs_path, src_mode, src_mtime);
    }

    fn scan_dir(
        &mut self,
        nodes: &mut Vec<Node>,
        host: &Path,
        rel: &str,
        cur: usize,
    ) -> Result<()> {
        let mut entries: Vec<PathBuf> = Vec::new();
        for e in std::fs::read_dir(host)? {
            entries.push(e?.path());
        }
        entries.sort_by_key(|p| name_bytes(p.file_name().map(Path::new).unwrap_or(p)));
        // sort_by_key on Vec<u8> works; re-sort explicitly for clarity of
        // byte ordering on the file-name component only.
        entries.sort_by(|a, b| {
            let na = a.file_name().map(|s| name_bytes(Path::new(s))).unwrap_or_default();
            let nb = b.file_name().map(|s| name_bytes(Path::new(s))).unwrap_or_default();
            na.cmp(&nb)
        });

        for host_path in entries {
            let fname = host_path
                .file_name()
                .map(|s| Path::new(s).to_path_buf())
                .unwrap_or_default();
            let name = name_bytes(&fname);
            let name_str = String::from_utf8_lossy(&name).into_owned();
            // In-image relative paths always use `/`, on every host OS.
            let child_rel = if rel.is_empty() {
                name_str.clone()
            } else {
                format!("{}/{}", rel, name_str)
            };
            if self.is_excluded(&child_rel) {
                continue;
            }

            let md = std::fs::symlink_metadata(&host_path)?;
            let ft = md.file_type();
            let _ = ft;
            let (src_mode, kind) = classify(&md, &host_path)?;
            let src_mtime = source_mtime(&md);

            let fs_path = self.fs_path(&child_rel);
            let mut node = Node::blank(name, fs_path.clone(), kind, cur);
            // Node.path for non-root equals the fs_config-style path.
            node.path = fs_path.clone();
            if matches!(node.kind, Kind::File) {
                node.size = md.len();
                node.src = Some(host_path.clone());
            }

            // Hard-link bookkeeping (regular files only).
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if matches!(node.kind, Kind::File) && md.nlink() > 1 {
                    let key = (md.dev(), md.ino());
                    if let Some(&first) = self.seen_ino.get(&key) {
                        node.link_target = Some(first);
                    } else {
                        self.seen_ino.insert(key, nodes.len());
                    }
                }
            }
            #[cfg(windows)]
            {
                if matches!(node.kind, Kind::File) {
                    if let Some(key) = windows_hardlink_key(&host_path) {
                        if let Some(&first) = self.seen_ino.get(&key) {
                            node.link_target = Some(first);
                        } else {
                            self.seen_ino.insert(key, nodes.len());
                        }
                    }
                }
            }
            #[cfg(not(any(unix, windows)))]
            {
                let _ = &md;
            }

            self.apply_attrs_mut(&mut node, &fs_path, src_mode, src_mtime);

            let idx = nodes.len();
            nodes.push(node);
            nodes[cur].children.push(idx);

            if matches!(nodes[idx].kind, Kind::Dir) {
                self.scan_dir(nodes, &host_path, &child_rel, idx)?;
            }
        }
        Ok(())
    }
}

fn classify(md: &std::fs::Metadata, host_path: &Path) -> Result<(u32, Kind)> {
    let ft = md.file_type();
    #[cfg(unix)]
    {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        let mode = md.mode() & 0o7777;
        if ft.is_dir() {
            return Ok((mode, Kind::Dir));
        }
        if ft.is_symlink() {
            let target = std::fs::read_link(host_path)?;
            return Ok((mode, Kind::Symlink(name_bytes(&target))));
        }
        if ft.is_file() {
            return Ok((mode, Kind::File));
        }
        if ft.is_char_device() {
            return Ok((mode, Kind::CharDev(md.rdev())));
        }
        if ft.is_block_device() {
            return Ok((mode, Kind::BlockDev(md.rdev())));
        }
        if ft.is_fifo() {
            return Ok((mode, Kind::Fifo));
        }
        if ft.is_socket() {
            return Ok((mode, Kind::Socket));
        }
        return Ok((mode, Kind::File));
    }
    #[allow(unreachable_code)]
    {
        // Non-Unix hosts (Windows) have no permission bits to read:
        // never derive modes from host metadata (e.g. readonly attr).
        // Use platform-independent defaults; fs_config may override.
        if ft.is_dir() {
            Ok((0o755, Kind::Dir))
        } else if ft.is_symlink() {
            let target = std::fs::read_link(host_path)?;
            // Normalize symlink targets to `/` separators inside images.
            let target = target.to_string_lossy().replace('\\', "/");
            Ok((0o777, Kind::Symlink(target.into_bytes())))
        } else {
            Ok((0o644, Kind::File))
        }
    }
}

pub fn scan(src_dir: &Path, opts: &ScanOptions) -> Result<(Tree, ScanReport)> {
    let root_md = std::fs::symlink_metadata(src_dir)
        .map_err(|e| DnaError::invalid(format!("cannot scan '{}': {}", src_dir.display(), e)))?;
    if !root_md.is_dir() {
        return Err(DnaError::invalid(format!(
            "'{}' is not a directory",
            src_dir.display()
        )));
    }

    let mp = opts.mount_point.trim_matches('/').to_string();

    let fs_config = match &opts.fs_config {
        Some(p) => Some(CannedFsConfig::load(p)?),
        None => None,
    };
    let contexts = match &opts.file_contexts {
        Some(p) => Some(FileContexts::load(std::slice::from_ref(p))?),
        None => None,
    };

    let mut exclude_regex = Vec::with_capacity(opts.exclude_regex.len());
    for pat in &opts.exclude_regex {
        exclude_regex.push(
            Regex::new(pat)
                .map_err(|e| DnaError::invalid(format!("bad exclude regex '{}': {}", pat, e)))?,
        );
    }
    let exclude_paths: Vec<String> = opts
        .exclude_paths
        .iter()
        .map(|s| s.replace('\\', "/").trim_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let mut scanner = Scanner {
        opts,
        mp: mp.clone(),
        fs_config,
        contexts,
        exclude_paths,
        exclude_regex,
        report: ScanReport::default(),
        seen_ino: HashMap::new(),
    };

    // Root node (path field is "" for the root).
    let (root_mode, _) = classify(&root_md, src_dir)?;
    let root_mtime = source_mtime(&root_md);
    let mut root = Node::blank(Vec::new(), String::new(), Kind::Dir, 0);
    let root_fs_path = mp.clone(); // may be ""
    scanner.apply_attrs_mut(&mut root, &root_fs_path, root_mode, root_mtime);
    root.path = String::new();
    root.parent = 0;

    let mut nodes: Vec<Node> = vec![root];
    scanner.scan_dir(&mut nodes, src_dir, "", 0)?;

    // Children were appended in sorted order already; sort defensively.
    for i in 0..nodes.len() {
        let mut children = std::mem::take(&mut nodes[i].children);
        children.sort_by(|&a, &b| nodes[a].name.cmp(&nodes[b].name));
        nodes[i].children = children;
    }
    compute_nlink(&mut nodes);

    Ok((Tree { nodes }, scanner.report))
}

// ---------------------------------------------------------------------------
// In-memory tree builder (test helper)
// ---------------------------------------------------------------------------

pub fn tree_from_entries(
    entries: Vec<(String, Kind, u32, u32, u32, Option<Vec<u8>>)>,
) -> Tree {
    let mut nodes: Vec<Node> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();

    let mut root = Node::blank(Vec::new(), String::new(), Kind::Dir, 0);
    root.mode = 0o755;
    root.nlink = 2;
    nodes.push(root);
    index.insert(String::new(), 0);

    // Ensure a node exists for `path` (creating intermediate dirs).
    fn ensure(
        nodes: &mut Vec<Node>,
        index: &mut HashMap<String, usize>,
        path: &str,
    ) -> usize {
        if let Some(&i) = index.get(path) {
            return i;
        }
        let parent_path = match path.rfind('/') {
            Some(pos) => &path[..pos],
            None => "",
        };
        let parent = ensure(nodes, index, parent_path);
        let name = match path.rfind('/') {
            Some(pos) => &path[pos + 1..],
            None => path,
        }
        .as_bytes()
        .to_vec();
        let mut n = Node::blank(name, path.to_string(), Kind::Dir, parent);
        n.mode = 0o755;
        let idx = nodes.len();
        nodes.push(n);
        index.insert(path.to_string(), idx);
        nodes[parent].children.push(idx);
        idx
    }

    for (rel, kind, mode, uid, gid, data) in entries {
        let path = rel.trim_matches('/').to_string();
        if path.is_empty() {
            // Explicit root entry.
            nodes[0].kind = kind;
            nodes[0].mode = mode & 0o7777;
            nodes[0].uid = uid;
            nodes[0].gid = gid;
            continue;
        }
        let is_new = !index.contains_key(&path);
        let idx = ensure(&mut nodes, &mut index, &path);
        let _ = is_new;
        let size = if matches!(kind, Kind::File) {
            data.as_ref().map(|d| d.len() as u64).unwrap_or(0)
        } else {
            0
        };
        nodes[idx].kind = kind;
        nodes[idx].mode = mode & 0o7777;
        nodes[idx].uid = uid;
        nodes[idx].gid = gid;
        nodes[idx].data = data;
        nodes[idx].size = size;
        nodes[idx].src = None;
    }

    for i in 0..nodes.len() {
        let mut children = std::mem::take(&mut nodes[i].children);
        children.sort_by(|&a, &b| nodes[a].name.cmp(&nodes[b].name));
        nodes[i].children = children;
    }
    compute_nlink(&mut nodes);
    Tree { nodes }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(p: &Path, data: &[u8]) {
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(p, data).unwrap();
    }

    fn by_path<'a>(tree: &'a Tree, path: &str) -> &'a Node {
        tree.nodes
            .iter()
            .find(|n| n.path == path)
            .unwrap_or_else(|| panic!("node '{}' not found", path))
    }

    fn xattr<'a>(n: &'a Node, name: &str) -> Option<&'a [u8]> {
        n.xattrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_slice())
    }

    #[test]
    fn scan_android_semantics() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        fs::create_dir_all(src.join("bin")).unwrap();
        fs::create_dir_all(src.join("emptydir")).unwrap();
        write(&src.join("bin/sh"), b"#!/bin/sh\n");
        write(&src.join("bin/tool"), b"tool-data");
        write(&src.join("file.txt"), b"hello");
        write(&src.join("skip.tmp"), b"x");
        write(&src.join("excluded.txt"), b"x");

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink("bin/sh", src.join("sh_link")).unwrap();
            fs::hard_link(src.join("bin/tool"), src.join("bin/tool2")).unwrap();
        }
        #[cfg(windows)]
        {
            fs::hard_link(src.join("bin/tool"), src.join("bin/tool2")).unwrap();
        }

        let fsconfig = dir.path().join("fs_config");
        fs::write(
            &fsconfig,
            "system 0 0 0755\n\
             system/bin 0 2000 0751\n\
             system/bin/sh 0 2000 0755 capabilities=0x1000\n",
        )
        .unwrap();

        let contexts = dir.path().join("file_contexts");
        fs::write(
            &contexts,
            "/system(/.*)? u:object_r:system_file:s0\n\
             /system/bin/sh u:object_r:shell_exec:s0\n",
        )
        .unwrap();

        let opts = ScanOptions {
            mount_point: "/system".to_string(),
            fs_config: Some(fsconfig),
            file_contexts: Some(contexts),
            timestamp: Some(1_700_000_000),
            exclude_paths: vec!["/excluded.txt".to_string()],
            exclude_regex: vec![r".*\.tmp$".to_string()],
            ..Default::default()
        };

        let (tree, report) = scan(&src, &opts).unwrap();

        // Root.
        let root = tree.root();
        assert_eq!(root.path, "");
        assert_eq!(root.name, Vec::<u8>::new());
        assert_eq!(root.mode, 0o755);
        assert_eq!(root.uid, 0);
        assert_eq!(root.mtime, 1_700_000_000);
        assert_eq!(root.mtime_nsec, 0);
        assert_eq!(
            xattr(root, "security.selinux"),
            Some(b"u:object_r:system_file:s0\0".as_slice())
        );

        // bin dir: fs_config uid/gid/mode.
        let bin = by_path(&tree, "system/bin");
        assert_eq!(bin.uid, 0);
        assert_eq!(bin.gid, 2000);
        assert_eq!(bin.mode, 0o751);
        assert_eq!(bin.mtime, 1_700_000_000);

        // sh: caps + specific selinux label, trailing NUL.
        let sh = by_path(&tree, "system/bin/sh");
        assert_eq!(sh.gid, 2000);
        assert_eq!(sh.mode, 0o755);
        assert_eq!(sh.size, 10);
        assert!(matches!(sh.kind, Kind::File));
        assert_eq!(sh.src.as_deref(), Some(src.join("bin/sh").as_path()));
        assert_eq!(
            xattr(sh, "security.capability"),
            Some(fsmeta::build_capability(0x1000).as_slice())
        );
        assert_eq!(
            xattr(sh, "security.selinux"),
            Some(b"u:object_r:shell_exec:s0\0".as_slice())
        );

        // file.txt: no fs_config entry -> uid/gid 0, source perms kept,
        // generic selinux label, recorded as missing from fs_config.
        let f = by_path(&tree, "system/file.txt");
        assert_eq!(f.uid, 0);
        assert_eq!(f.gid, 0);
        assert_eq!(f.mode & !0o7777, 0);
        #[cfg(unix)]
        assert_eq!(f.mode, 0o644);
        #[cfg(not(unix))]
        assert_eq!(f.mode, 0o644);
        assert_eq!(
            xattr(f, "security.selinux"),
            Some(b"u:object_r:system_file:s0\0".as_slice())
        );
        assert!(report.missing_fs_config.iter().any(|p| p == "system/file.txt"));
        assert!(report.missing_context.is_empty());

        // Exclusions.
        assert!(tree.nodes.iter().all(|n| n.path != "system/excluded.txt"));
        assert!(tree.nodes.iter().all(|n| n.path != "system/skip.tmp"));

        // Empty dir present; children sorted by name bytes.
        let empty = by_path(&tree, "system/emptydir");
        assert!(matches!(empty.kind, Kind::Dir));
        assert!(empty.children.is_empty());
        let names: Vec<Vec<u8>> = root.children.iter().map(|&i| tree.nodes[i].name.clone()).collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);

        // Walk is pre-order starting at root.
        let walk = tree.walk();
        assert_eq!(walk[0], 0);
        assert_eq!(walk.len(), tree.nodes.len());

        // full_type_mode.
        let sh_idx = tree.nodes.iter().position(|n| n.path == "system/bin/sh").unwrap();
        assert_eq!(tree.full_type_mode(sh_idx), 0o100755);
        assert_eq!(tree.full_type_mode(0), 0o040755);

        // Dir nlink: root has subdirs bin + emptydir => 2 + 2 = 4.
        assert_eq!(root.nlink, 4);
        assert_eq!(bin.nlink, 2); // no subdirs

        #[cfg(unix)]
        {
            // Symlink recorded, not followed.
            let link = by_path(&tree, "system/sh_link");
            assert_eq!(link.kind, Kind::Symlink(b"bin/sh".to_vec()));

            // Hard link: second occurrence points at the first, nlink 2.
            let tool = by_path(&tree, "system/bin/tool");
            let tool2 = by_path(&tree, "system/bin/tool2");
            assert_eq!(tool.link_target, None);
            let tool_idx = tree.nodes.iter().position(|n| n.path == "system/bin/tool").unwrap();
            assert_eq!(tool2.link_target, Some(tool_idx));
            assert_eq!(tool.nlink, 2);
            assert_eq!(tool2.nlink, 2);
        }
        #[cfg(windows)]
        {
            let tool = by_path(&tree, "system/bin/tool");
            let tool2 = by_path(&tree, "system/bin/tool2");
            assert_eq!(tool.link_target, None);
            let tool_idx = tree.nodes.iter().position(|n| n.path == "system/bin/tool").unwrap();
            assert_eq!(tool2.link_target, Some(tool_idx));
            assert_eq!(tool.nlink, 2);
            assert_eq!(tool2.nlink, 2);
        }
    }

    #[test]
    fn scan_uid_offsets_and_force() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        fs::create_dir_all(&src).unwrap();
        write(&src.join("a"), b"a");

        let fsconfig = dir.path().join("fs_config");
        fs::write(&fsconfig, "vendor 100 200 0755\nvendor/a 100 200 0644\n").unwrap();

        let opts = ScanOptions {
            mount_point: "/vendor/".to_string(),
            fs_config: Some(fsconfig),
            uid_offset: 1000,
            gid_offset: 2000,
            force_gid: Some(300),
            ..Default::default()
        };
        let (tree, _) = scan(&src, &opts).unwrap();
        let a = by_path(&tree, "vendor/a");
        assert_eq!(a.uid, 1100);
        assert_eq!(a.gid, 2300); // forced 300 + offset 2000
        assert_eq!(a.mode, 0o644);

        // all_root wins over fs_config ids before offsets.
        let opts2 = ScanOptions {
            all_root: true,
            ..Default::default()
        };
        let (tree2, report2) = scan(&src, &opts2).unwrap();
        assert_eq!(tree2.root().uid, 0);
        assert!(report2.missing_fs_config.is_empty());
        assert!(report2.missing_context.is_empty());
        // Default mount point "/": child path has no prefix.
        assert!(tree2.nodes.iter().any(|n| n.path == "a"));
    }

    #[test]
    fn tree_from_entries_builds_parents() {
        let tree = tree_from_entries(vec![
            (
                "system/bin/sh".to_string(),
                Kind::File,
                0o755,
                0,
                2000,
                Some(b"#!/bin/sh\n".to_vec()),
            ),
            ("system/bin".to_string(), Kind::Dir, 0o751, 0, 2000, None),
            ("system/etc/hosts".to_string(), Kind::File, 0o644, 0, 0, None),
            (
                "system/bin/link".to_string(),
                Kind::Symlink(b"sh".to_vec()),
                0o777,
                0,
                0,
                None,
            ),
        ]);

        assert_eq!(tree.root().path, "");
        let sh = by_path(&tree, "system/bin/sh");
        assert_eq!(sh.size, 10);
        assert_eq!(sh.data.as_deref(), Some(b"#!/bin/sh\n".as_slice()));
        assert_eq!(sh.gid, 2000);
        assert_eq!(sh.src, None);

        // Explicit dir entry updates the implicitly created parent.
        let bin = by_path(&tree, "system/bin");
        assert_eq!(bin.mode, 0o751);

        // Implicit intermediate dir.
        let etc = by_path(&tree, "system/etc");
        assert!(matches!(etc.kind, Kind::Dir));
        assert_eq!(etc.mode, 0o755);

        // Children sorted by name: link, sh.
        let bin_idx = tree.nodes.iter().position(|n| n.path == "system/bin").unwrap();
        let child_names: Vec<&[u8]> = tree.nodes[bin_idx]
            .children
            .iter()
            .map(|&i| tree.nodes[i].name.as_slice())
            .collect();
        assert_eq!(child_names, vec![b"link".as_slice(), b"sh".as_slice()]);

        // Parent pointers and nlink.
        assert_eq!(tree.nodes[bin_idx].parent, {
            tree.nodes.iter().position(|n| n.path == "system").unwrap()
        });
        assert_eq!(tree.root().nlink, 3); // 2 + one subdir (system)
        assert_eq!(sh.nlink, 1);

        let link = by_path(&tree, "system/bin/link");
        assert_eq!(link.kind, Kind::Symlink(b"sh".to_vec()));
        assert_eq!(link.size, 0);

        // Walk covers everything, root first.
        let walk = tree.walk();
        assert_eq!(walk[0], 0);
        assert_eq!(walk.len(), tree.nodes.len());
    }
}
