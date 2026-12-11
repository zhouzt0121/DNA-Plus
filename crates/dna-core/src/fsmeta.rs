use std::collections::HashMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use regex::RegexBuilder;

use crate::{DnaError, Result};

// ---------------------------------------------------------------------
// 1. derive_img_basename
// ---------------------------------------------------------------------

pub fn derive_img_basename(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let base_start = path
        .rfind(|c| c == '/' || c == '\\')
        .map(|i| i + 1)
        .unwrap_or(0);
    let base = &path[base_start..];
    match base.find('.') {
        Some(dot) => base[..dot].to_string(),
        None => base.to_string(),
    }
}

// ---------------------------------------------------------------------
// 2. escape_context_path
// ---------------------------------------------------------------------

pub fn escape_context_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '.' | '+' | '[' | ']' | '*' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

// ---------------------------------------------------------------------
// 3. security.capability
// ---------------------------------------------------------------------

const VFS_CAP_REVISION_MASK: u32 = 0xFF00_0000;
const VFS_CAP_REVISION_1: u32 = 0x0100_0000;
const VFS_CAP_REVISION_2: u32 = 0x0200_0000;
const VFS_CAP_FLAGS_EFFECTIVE: u32 = 0x0000_0001;
const XATTR_CAPS_SZ_1: usize = 12;
const XATTR_CAPS_SZ_2: usize = 20;

fn get_le32(p: &[u8]) -> u32 {
    u32::from_le_bytes([p[0], p[1], p[2], p[3]])
}

fn put_le32(dst: &mut [u8], v: u32) {
    dst[..4].copy_from_slice(&v.to_le_bytes());
}

pub fn parse_capability(value: &[u8]) -> u64 {
    if value.len() < 4 {
        return 0;
    }
    let magic_etc = get_le32(&value[0..4]);
    let version = magic_etc & VFS_CAP_REVISION_MASK;
    match version {
        VFS_CAP_REVISION_1 => {
            if value.len() != XATTR_CAPS_SZ_1 {
                return 0;
            }
            get_le32(&value[4..8]) as u64
        }
        VFS_CAP_REVISION_2 => {
            if value.len() != XATTR_CAPS_SZ_2 {
                return 0;
            }
            // Correct (Android/kernel) layout: permitted[0] @4,
            // permitted[1] @8, inheritable @12..20 (zero in practice).
            // The original DNA C code read the high word at +12
            // (the inheritable slot, which is zero for blobs written
            // by Android/e2fsdroid). OR-ing both slots preserves the
            // high bits for blobs produced by either layout while
            // inheritable is zero, and keeps build/parse a round trip.
            let lo = get_le32(&value[4..8]) as u64;
            let hi = (get_le32(&value[8..12]) | get_le32(&value[12..16])) as u64;
            lo | (hi << 32)
        }
        _ => 0,
    }
}

pub fn build_capability(caps: u64) -> Vec<u8> {
    let mut out = vec![0u8; XATTR_CAPS_SZ_2];
    let magic_etc =
        VFS_CAP_REVISION_2 | if caps != 0 { VFS_CAP_FLAGS_EFFECTIVE } else { 0 };
    put_le32(&mut out[0..4], magic_etc);
    put_le32(&mut out[4..8], caps as u32); // permitted lo
    put_le32(&mut out[8..12], (caps >> 32) as u32); // permitted hi
    // inheritable lo/hi at 12..20 stay zero.
    out
}

// ---------------------------------------------------------------------
// 4. ConfigWriter
// ---------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Style {
    Ext,
    Erofs,
    F2fs,
}

pub struct ConfigWriter {
    fs_config: BufWriter<File>,
    file_contexts: BufWriter<File>,
    img_basename: String,
    mount: String,
    style: Style,
}

fn cap_suffix(caps: u64) -> String {
    if caps != 0 {
        format!(" capabilities=0x{:X}", caps)
    } else {
        String::new()
    }
}

impl ConfigWriter {
    pub fn create(
        config_dir: &Path,
        img_basename: &str,
        mount: &str,
        style: Style,
    ) -> Result<ConfigWriter> {
        let fs_path = config_dir.join(format!("{}_fs_config", img_basename));
        let fc_path = config_dir.join(format!("{}_file_contexts", img_basename));
        let fs_config = BufWriter::new(File::create(&fs_path)?);
        let file_contexts = BufWriter::new(File::create(&fc_path)?);
        Ok(ConfigWriter {
            fs_config,
            file_contexts,
            img_basename: img_basename.to_string(),
            mount: mount.to_string(),
            style,
        })
    }

    pub fn record(
        &mut self,
        path: &str,
        uid: u32,
        gid: u32,
        mode: u32,
        capabilities: u64,
        selinux_label: Option<&str>,
    ) -> Result<()> {
        let is_root = path.is_empty();
        let is_lost_found = path == "/lost+found";
        let perm = mode & 0o777;
        let cap = cap_suffix(capabilities);

        match self.style {
            Style::Ext => {
                if is_lost_found {
                    return Ok(());
                }
                if is_root {
                    // path is "", so this line starts with a space.
                    writeln!(self.fs_config, "{} {} {} {:04o}{}", path, uid, gid, perm, cap)?;
                }
                writeln!(
                    self.fs_config,
                    "{}{} {} {} {:04o}{}",
                    self.img_basename, path, uid, gid, perm, cap
                )?;
                if is_root {
                    writeln!(self.fs_config, "{}/lost+found 0 0 0755", self.img_basename)?;
                }
            }
            Style::Erofs => {
                if is_root {
                    writeln!(self.fs_config, "/ {} {} {:04o}{}", uid, gid, perm, cap)?;
                    writeln!(
                        self.fs_config,
                        "{}/ {} {} {:04o}{}",
                        self.mount, uid, gid, perm, cap
                    )?;
                    writeln!(self.fs_config, "{}/lost+found 0 0 0755", self.mount)?;
                } else if !is_lost_found {
                    writeln!(
                        self.fs_config,
                        "{}{} {} {} {:04o}{}",
                        self.mount, path, uid, gid, perm, cap
                    )?;
                }
            }
            Style::F2fs => {
                if is_root {
                    writeln!(self.fs_config, "/ {} {} {:04o}{}", uid, gid, perm, cap)?;
                    writeln!(self.fs_config, "{}/lost+found 0 0 0755", self.img_basename)?;
                    // f2fs C code uses full_path "/" for the root,
                    // so the line is img_basename + "/" with a trailing slash.
                    writeln!(
                        self.fs_config,
                        "{}/ {} {} {:04o}{}",
                        self.img_basename, uid, gid, perm, cap
                    )?;
                } else if !is_lost_found {
                    writeln!(
                        self.fs_config,
                        "{}{} {} {} {:04o}{}",
                        self.img_basename, path, uid, gid, perm, cap
                    )?;
                }
            }
        }

        if let Some(label) = selinux_label {
            let prefix: &str = if self.style == Style::Erofs {
                &self.mount
            } else {
                &self.img_basename
            };
            if is_root {
                writeln!(self.file_contexts, "/ {}", label)?;
                writeln!(self.file_contexts, "/{} {}", prefix, label)?;
                writeln!(self.file_contexts, "/{}/ {}", prefix, label)?;
                writeln!(self.file_contexts, "/{}/lost\\+found {}", prefix, label)?;
            } else if !is_lost_found {
                let escaped = escape_context_path(path);
                writeln!(self.file_contexts, "/{}{} {}", prefix, escaped, label)?;
            }
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<()> {
        self.fs_config.flush()?;
        self.file_contexts.flush()?;
        Ok(())
    }
}

// ---------------------------------------------------------------------
// 5. CannedFsConfig
// ---------------------------------------------------------------------

pub struct CannedFsConfig {
    entries: HashMap<String, (u32, u32, u32, u64)>,
}

fn parse_cap_value(v: &str) -> u64 {
    let mut result: u64 = 0;
    for part in v.split('|') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let val = if let Some(hex) = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")) {
            u64::from_str_radix(hex, 16).unwrap_or(0)
        } else {
            part.parse::<u64>().unwrap_or(0)
        };
        result |= val;
    }
    result
}

impl CannedFsConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let content = std::fs::read_to_string(path)?;
        let mut entries: HashMap<String, (u32, u32, u32, u64)> = HashMap::new();
        for raw_line in content.lines() {
            if raw_line.trim().is_empty() {
                continue;
            }
            let is_root_line = raw_line.starts_with(' ') || raw_line.starts_with('\t');
            let tokens: Vec<&str> = raw_line.split_whitespace().collect();
            if tokens.is_empty() {
                continue;
            }
            let (entry_path, uid_s, gid_s, mode_s, rest): (String, &str, &str, &str, &[&str]) =
                if is_root_line {
                    if tokens.len() < 3 {
                        continue;
                    }
                    (String::new(), tokens[0], tokens[1], tokens[2], &tokens[3..])
                } else {
                    if tokens.len() < 4 {
                        continue;
                    }
                    let p = tokens[0];
                    let stored = if p == "/" {
                        String::new()
                    } else {
                        p.trim_start_matches('/').to_string()
                    };
                    (stored, tokens[1], tokens[2], tokens[3], &tokens[4..])
                };
            let uid: u32 = uid_s.parse().map_err(|_| {
                DnaError::format(format!("invalid uid '{}' in fs_config", uid_s))
            })?;
            let gid: u32 = gid_s.parse().map_err(|_| {
                DnaError::format(format!("invalid gid '{}' in fs_config", gid_s))
            })?;
            let mode: u32 = u32::from_str_radix(mode_s, 8).map_err(|_| {
                DnaError::format(format!("invalid mode '{}' in fs_config", mode_s))
            })?;
            let mut caps: u64 = 0;
            for tok in rest {
                if let Some(v) = tok.strip_prefix("capabilities=") {
                    caps = parse_cap_value(v);
                    break;
                }
            }
            entries.insert(entry_path, (uid, gid, mode, caps));
        }
        Ok(CannedFsConfig { entries })
    }

    pub fn lookup(&self, path: &str) -> Option<(u32, u32, u32, u64)> {
        let key = path.trim_start_matches('/');
        self.entries.get(key).copied()
    }
}

// ---------------------------------------------------------------------
// 6. FileContexts
// ---------------------------------------------------------------------

struct Spec {
    regex: regex::Regex,
    // None = any type (omitted, or "--" which libselinux treats as
    // wildcard / mode 0). Some(mask) = must match S_IFMT exactly.
    file_type: Option<u32>,
    context: String,
    exact: bool,
}

pub struct FileContexts {
    // Ordered as libselinux searches: regex (meta) specs first in
    // file order, then exact (meta-free) specs in file order.
    // lookup() iterates this in reverse, so the last exact spec
    // wins first, then the last regex spec.
    specs: Vec<Spec>,
}

fn parse_file_type_token(tok: &str) -> Option<Option<u32>> {
    // Outer None: not a file-type token. Inner None: "--" (any).
    match tok {
        "--" => Some(None),
        "-" => Some(Some(0o100000)),      // S_IFREG
        "-d" => Some(Some(0o040000)),     // S_IFDIR
        "-c" => Some(Some(0o020000)),     // S_IFCHR
        "-b" => Some(Some(0o060000)),     // S_IFBLK
        "-l" => Some(Some(0o120000)),     // S_IFLNK
        "-p" => Some(Some(0o010000)),     // S_IFIFO
        "-s" => Some(Some(0o140000)),     // S_IFSOCK
        _ => None,
    }
}

fn is_exact_spec(pattern: &str) -> bool {
    !pattern
        .chars()
        .any(|c| matches!(c, '.' | '^' | '$' | '?' | '*' | '+' | '|' | '[' | '(' | '{' | '\\'))
}

impl FileContexts {
    pub fn load(paths: &[PathBuf]) -> Result<Self> {
        let mut regex_specs: Vec<Spec> = Vec::new();
        let mut exact_specs: Vec<Spec> = Vec::new();
        for path in paths {
            let content = std::fs::read_to_string(path)?;
            for raw_line in content.lines() {
                let line = raw_line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let tokens: Vec<&str> = line.split_whitespace().collect();
                if tokens.len() < 2 {
                    continue;
                }
                let (pattern, file_type, context) =
                    if tokens.len() >= 3 {
                        match parse_file_type_token(tokens[1]) {
                            Some(ft) => (tokens[0], ft, tokens[2]),
                            None => (tokens[0], None, tokens[1]),
                        }
                    } else {
                        (tokens[0], None, tokens[1])
                    };
                let anchored = format!("^(?:{})$", pattern);
                let compiled = RegexBuilder::new(&anchored)
                    .size_limit(64 * 1024 * 1024)
                    .dfa_size_limit(64 * 1024 * 1024)
                    .build()
                    .map_err(|e| {
                        DnaError::format(format!("invalid regex '{}': {}", pattern, e))
                    })?;
                let spec = Spec {
                    regex: compiled,
                    file_type,
                    context: context.to_string(),
                    exact: is_exact_spec(pattern),
                };
                if spec.exact {
                    exact_specs.push(spec);
                } else {
                    regex_specs.push(spec);
                }
            }
        }
        let mut specs = regex_specs;
        specs.extend(exact_specs);
        Ok(FileContexts { specs })
    }

    pub fn lookup(&self, path: &str, mode: u32) -> Option<&str> {
        for spec in self.specs.iter().rev() {
            if let Some(want) = spec.file_type {
                if mode & 0o170000 != want {
                    continue;
                }
            }
            if spec.regex.is_match(path) {
                if spec.context == "<<none>>" {
                    return None;
                }
                return Some(&spec.context);
            }
        }
        None
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    const S_IFREG: u32 = 0o100000;
    const S_IFDIR: u32 = 0o040000;
    const S_IFLNK: u32 = 0o120000;

    // -- basename ----------------------------------------------------

    #[test]
    fn basename_basic() {
        assert_eq!(derive_img_basename("system.img"), "system");
        assert_eq!(derive_img_basename("/path/to/vendor.img"), "vendor");
        assert_eq!(derive_img_basename("noext"), "noext");
        assert_eq!(derive_img_basename(""), "");
        assert_eq!(derive_img_basename("/a/b/"), "");
    }

    #[test]
    fn basename_first_dot_and_backslash() {
        assert_eq!(derive_img_basename("archive.tar.gz"), "archive");
        assert_eq!(derive_img_basename("/a.b/system.img"), "system");
        assert_eq!(derive_img_basename("C:\\path\\system.img"), "system");
        assert_eq!(derive_img_basename("dir\\sub\\vendor.img"), "vendor");
        assert_eq!(derive_img_basename(".hidden"), "");
        assert_eq!(derive_img_basename("/x/.img"), "");
    }

    // -- escape ------------------------------------------------------

    #[test]
    fn escape_all_specials() {
        assert_eq!(
            escape_context_path("/a.b+c[d]*e\\f"),
            "/a\\.b\\+c\\[d\\]\\*e\\\\f"
        );
        assert_eq!(escape_context_path("/plain/path"), "/plain/path");
        assert_eq!(escape_context_path(""), "");
        assert_eq!(escape_context_path("/lost+found"), "/lost\\+found");
    }

    // -- capability --------------------------------------------------

    fn le32_bytes(v: u32) -> [u8; 4] {
        v.to_le_bytes()
    }

    #[test]
    fn capability_rev1() {
        let mut blob = Vec::new();
        blob.extend_from_slice(&le32_bytes(0x0100_0000));
        blob.extend_from_slice(&le32_bytes(0x0000_2800));
        blob.extend_from_slice(&le32_bytes(0)); // inheritable
        assert_eq!(blob.len(), 12);
        assert_eq!(parse_capability(&blob), 0x2800);
    }

    #[test]
    fn capability_rev2_manual() {
        let mut blob = vec![0u8; 20];
        blob[0..4].copy_from_slice(&le32_bytes(0x0200_0001));
        blob[4..8].copy_from_slice(&le32_bytes(0x0000_2800)); // permitted lo
        blob[8..12].copy_from_slice(&le32_bytes(0x0000_0002)); // permitted hi
        assert_eq!(parse_capability(&blob), 0x2_0000_2800);
    }

    #[test]
    fn capability_build_round_trip() {
        // CAP_NET_RAW | CAP_NET_BIND_SERVICE = (1<<13)|(1<<10)
        let caps: u64 = (1 << 13) | (1 << 10);
        assert_eq!(caps, 0x2400);
        let blob = build_capability(caps);
        assert_eq!(blob.len(), 20);
        assert_eq!(get_le32(&blob[0..4]), 0x0200_0001);
        assert_eq!(get_le32(&blob[4..8]), 0x2400);
        assert_eq!(get_le32(&blob[8..12]), 0);
        assert_eq!(get_le32(&blob[12..16]), 0);
        assert_eq!(get_le32(&blob[16..20]), 0);
        assert_eq!(parse_capability(&blob), caps);

        // high bits round trip too
        let caps_hi: u64 = (1u64 << 40) | (1 << 10);
        assert_eq!(parse_capability(&build_capability(caps_hi)), caps_hi);

        // zero caps: EFFECTIVE flag clear
        let blob0 = build_capability(0);
        assert_eq!(get_le32(&blob0[0..4]), 0x0200_0000);
        assert_eq!(parse_capability(&blob0), 0);
    }

    #[test]
    fn capability_invalid() {
        assert_eq!(parse_capability(&[]), 0);
        assert_eq!(parse_capability(&[1, 2]), 0);
        // wrong length for rev1
        let mut blob = Vec::new();
        blob.extend_from_slice(&le32_bytes(0x0100_0000));
        blob.extend_from_slice(&le32_bytes(0x2800));
        assert_eq!(parse_capability(&blob), 0);
        // wrong length for rev2
        let mut blob2 = build_capability(0x2800);
        blob2.truncate(12);
        assert_eq!(parse_capability(&blob2), 0);
        // unknown revision
        let mut blob3 = vec![0u8; 20];
        blob3[0..4].copy_from_slice(&le32_bytes(0x0300_0000));
        blob3[4..8].copy_from_slice(&le32_bytes(0x2800));
        assert_eq!(parse_capability(&blob3), 0);
    }

    // -- ConfigWriter ------------------------------------------------

    fn run_tree(style: Style) -> (String, String) {
        let dir = tempfile::tempdir().unwrap();
        let mut w = ConfigWriter::create(dir.path(), "system", "system", style).unwrap();
        let caps: u64 = (1 << 13) | (1 << 10);
        w.record("", 0, 0, 0o40755, 0, Some("u:object_r:root:s0")).unwrap();
        w.record("/bin", 0, 2000, 0o40755, 0, Some("u:object_r:bin:s0")).unwrap();
        w.record("/bin/sh", 0, 2000, 0o100755, caps, Some("u:object_r:sh:s0")).unwrap();
        w.record("/lost+found", 0, 0, 0o40755, 0, Some("u:object_r:lost:s0")).unwrap();
        w.record("/a.b+c", 0, 0, 0o100644, 0, Some("u:object_r:ab:s0")).unwrap();
        w.finish().unwrap();
        let fs = std::fs::read_to_string(dir.path().join("system_fs_config")).unwrap();
        let fc = std::fs::read_to_string(dir.path().join("system_file_contexts")).unwrap();
        (fs, fc)
    }

    const EXPECTED_FC: &str = "/ u:object_r:root:s0\n\
        /system u:object_r:root:s0\n\
        /system/ u:object_r:root:s0\n\
        /system/lost\\+found u:object_r:root:s0\n\
        /system/bin u:object_r:bin:s0\n\
        /system/bin/sh u:object_r:sh:s0\n\
        /system/a\\.b\\+c u:object_r:ab:s0\n";

    #[test]
    fn config_writer_ext() {
        let (fs, fc) = run_tree(Style::Ext);
        let expected = " 0 0 0755\n\
            system 0 0 0755\n\
            system/lost+found 0 0 0755\n\
            system/bin 0 2000 0755\n\
            system/bin/sh 0 2000 0755 capabilities=0x2400\n\
            system/a.b+c 0 0 0644\n";
        assert_eq!(fs, expected);
        assert_eq!(fc, EXPECTED_FC);
    }

    #[test]
    fn config_writer_erofs() {
        let (fs, fc) = run_tree(Style::Erofs);
        let expected = "/ 0 0 0755\n\
            system/ 0 0 0755\n\
            system/lost+found 0 0 0755\n\
            system/bin 0 2000 0755\n\
            system/bin/sh 0 2000 0755 capabilities=0x2400\n\
            system/a.b+c 0 0 0644\n";
        assert_eq!(fs, expected);
        assert_eq!(fc, EXPECTED_FC);
    }

    #[test]
    fn config_writer_f2fs() {
        let (fs, fc) = run_tree(Style::F2fs);
        let expected = "/ 0 0 0755\n\
            system/lost+found 0 0 0755\n\
            system/ 0 0 0755\n\
            system/bin 0 2000 0755\n\
            system/bin/sh 0 2000 0755 capabilities=0x2400\n\
            system/a.b+c 0 0 0644\n";
        assert_eq!(fs, expected);
        assert_eq!(fc, EXPECTED_FC);
    }

    #[test]
    fn config_writer_no_label_no_contexts() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = ConfigWriter::create(dir.path(), "vendor", "vendor", Style::Ext).unwrap();
        w.record("", 0, 0, 0o40755, 0, None).unwrap();
        w.record("/bin/sh", 0, 2000, 0o100755, 0, None).unwrap();
        w.finish().unwrap();
        let fc = std::fs::read_to_string(dir.path().join("vendor_file_contexts")).unwrap();
        assert_eq!(fc, "");
    }

    // -- CannedFsConfig ----------------------------------------------

    fn write_temp(dir: &Path, name: &str, content: &str) -> PathBuf {
        let p = dir.join(name);
        let mut f = File::create(&p).unwrap();
        f.write_all(content.as_bytes()).unwrap();
        p
    }

    #[test]
    fn canned_load_and_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let p = write_temp(
            dir.path(),
            "fs_config",
            " 0 0 0755\n\
             system/bin/sh 0 2000 0755 capabilities=0x2800\n\
             /system/bin 0 2000 0755\n\
             system/etc/file 0 0 0644 capabilities=4096 extra_field\n\
             system/etc/dec 0 0 0644 capabilities=10240\n",
        );
        let cfg = CannedFsConfig::load(&p).unwrap();
        assert_eq!(cfg.lookup(""), Some((0, 0, 0o755, 0)));
        assert_eq!(cfg.lookup("/"), Some((0, 0, 0o755, 0)));
        assert_eq!(cfg.lookup("system/bin/sh"), Some((0, 2000, 0o755, 0x2800)));
        assert_eq!(cfg.lookup("system/bin"), Some((0, 2000, 0o755, 0)));
        assert_eq!(cfg.lookup("/system/bin"), Some((0, 2000, 0o755, 0)));
        assert_eq!(cfg.lookup("system/etc/file"), Some((0, 0, 0o644, 4096)));
        assert_eq!(cfg.lookup("system/etc/dec"), Some((0, 0, 0o644, 10240)));
        // exact match only
        assert_eq!(cfg.lookup("system/bin/s"), None);
        assert_eq!(cfg.lookup("system"), None);
        assert_eq!(cfg.lookup("nope"), None);
    }

    #[test]
    fn canned_root_slash_line() {
        let dir = tempfile::tempdir().unwrap();
        let p = write_temp(dir.path(), "fs_config", "/ 0 0 0755 capabilities=0x1\n");
        let cfg = CannedFsConfig::load(&p).unwrap();
        assert_eq!(cfg.lookup(""), Some((0, 0, 0o755, 1)));
    }

    // -- FileContexts ------------------------------------------------

    #[test]
    fn file_contexts_regex_vs_exact() {
        let dir = tempfile::tempdir().unwrap();
        let p = write_temp(
            dir.path(),
            "file_contexts",
            "# comment line\n\
             \n\
             /system(/.*)? u:object_r:system_file:s0\n\
             /system/bin/sh u:object_r:sh_exec:s0\n",
        );
        let fc = FileContexts::load(&[p]).unwrap();
        // exact beats regex
        assert_eq!(
            fc.lookup("/system/bin/sh", S_IFREG | 0o755),
            Some("u:object_r:sh_exec:s0")
        );
        assert_eq!(
            fc.lookup("/system/etc/hosts", S_IFREG | 0o644),
            Some("u:object_r:system_file:s0")
        );
        assert_eq!(fc.lookup("/other", S_IFREG), None);
        // anchored: partial prefix must not match exact spec,
        // but the regex spec still covers it via (/.*)?
        assert_eq!(
            fc.lookup("/system/bin/shx", S_IFREG),
            Some("u:object_r:system_file:s0")
        );
        assert_eq!(fc.lookup("/systemx", S_IFREG), None);
    }

    #[test]
    fn file_contexts_exact_after_regex_in_file_still_wins() {
        // exact spec listed BEFORE the regex in the file: libselinux
        // ordering (regex specs first, exact specs last, searched
        // from the end) still makes the exact spec win.
        let dir = tempfile::tempdir().unwrap();
        let p = write_temp(
            dir.path(),
            "file_contexts",
            "/system/bin/sh u:object_r:sh_exec:s0\n\
             /system(/.*)? u:object_r:system_file:s0\n",
        );
        let fc = FileContexts::load(&[p]).unwrap();
        assert_eq!(
            fc.lookup("/system/bin/sh", S_IFREG),
            Some("u:object_r:sh_exec:s0")
        );
    }

    #[test]
    fn file_contexts_file_type_filter() {
        let dir = tempfile::tempdir().unwrap();
        let p = write_temp(
            dir.path(),
            "file_contexts",
            "/data(/.*)? u:object_r:any:s0\n\
             /data(/.*)? -d u:object_r:dir:s0\n\
             /data/link -l u:object_r:link:s0\n",
        );
        let fc = FileContexts::load(&[p]).unwrap();
        assert_eq!(
            fc.lookup("/data/foo", S_IFDIR | 0o755),
            Some("u:object_r:dir:s0")
        );
        assert_eq!(
            fc.lookup("/data/foo", S_IFREG | 0o644),
            Some("u:object_r:any:s0")
        );
        // -l exact spec: matches symlink, not regular file
        assert_eq!(
            fc.lookup("/data/link", S_IFLNK | 0o777),
            Some("u:object_r:link:s0")
        );
        assert_eq!(
            fc.lookup("/data/link", S_IFREG | 0o644),
            Some("u:object_r:any:s0")
        );
    }

    #[test]
    fn file_contexts_double_dash_is_any() {
        let dir = tempfile::tempdir().unwrap();
        let p = write_temp(
            dir.path(),
            "file_contexts",
            "/dev(/.*)? -- u:object_r:device:s0\n",
        );
        let fc = FileContexts::load(&[p]).unwrap();
        assert_eq!(fc.lookup("/dev/null", 0o020000 | 0o666), Some("u:object_r:device:s0"));
        assert_eq!(fc.lookup("/dev/foo", S_IFREG), Some("u:object_r:device:s0"));
        assert_eq!(fc.lookup("/dev", S_IFDIR), Some("u:object_r:device:s0"));
    }

    #[test]
    fn file_contexts_none_context() {
        let dir = tempfile::tempdir().unwrap();
        let p = write_temp(
            dir.path(),
            "file_contexts",
            "/system(/.*)? u:object_r:system_file:s0\n\
             /system/secret <<none>>\n",
        );
        let fc = FileContexts::load(&[p]).unwrap();
        assert_eq!(fc.lookup("/system/secret", S_IFREG), None);
        assert_eq!(
            fc.lookup("/system/other", S_IFREG),
            Some("u:object_r:system_file:s0")
        );
    }

    #[test]
    fn file_contexts_escaped_entries() {
        let dir = tempfile::tempdir().unwrap();
        let escaped = escape_context_path("/a.b+c");
        assert_eq!(escaped, "/a\\.b\\+c");
        let content = format!("{} u:object_r:ab:s0\n", escaped);
        let p = write_temp(dir.path(), "file_contexts", &content);
        let fc = FileContexts::load(&[p]).unwrap();
        assert_eq!(fc.lookup("/a.b+c", S_IFREG), Some("u:object_r:ab:s0"));
        // '.' and '+' are literal in the escaped pattern
        assert_eq!(fc.lookup("/aXb+c", S_IFREG), None);
        assert_eq!(fc.lookup("/a.bbbbc", S_IFREG), None);
        assert_eq!(fc.lookup("/a.bc", S_IFREG), None);
    }

    #[test]
    fn file_contexts_last_regex_wins() {
        let dir = tempfile::tempdir().unwrap();
        let p = write_temp(
            dir.path(),
            "file_contexts",
            "/system(/.*)? u:object_r:first:s0\n\
             /system/bin(/.*)? u:object_r:second:s0\n",
        );
        let fc = FileContexts::load(&[p]).unwrap();
        assert_eq!(
            fc.lookup("/system/bin/sh", S_IFREG),
            Some("u:object_r:second:s0")
        );
        assert_eq!(
            fc.lookup("/system/etc/x", S_IFREG),
            Some("u:object_r:first:s0")
        );
    }
}
