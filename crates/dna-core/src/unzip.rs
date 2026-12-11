//! Info-ZIP compatible subset used by scripts (`dna unzip ...`).

use crate::{DnaError, Result};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use zip::ZipArchive;

#[derive(Debug, Clone)]
pub struct UnzipOptions {
    pub overwrite: Option<bool>,
    pub quiet: bool,
    pub exdir: PathBuf,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}

impl Default for UnzipOptions {
    fn default() -> Self {
        UnzipOptions {
            overwrite: None,
            quiet: false,
            exdir: PathBuf::from("."),
            include: Vec::new(),
            exclude: Vec::new(),
        }
    }
}

pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let mut px = 0usize;
    let mut tx = 0usize;
    let mut star: Option<usize> = None;
    let mut retry = 0usize;
    while tx < t.len() {
        if px < p.len() && (p[px] == '?' || p[px] == t[tx]) {
            px += 1;
            tx += 1;
        } else if px < p.len() && p[px] == '*' {
            star = Some(px);
            retry = tx;
            px += 1;
        } else if let Some(s) = star {
            px = s + 1;
            retry += 1;
            tx = retry;
        } else {
            return false;
        }
    }
    while px < p.len() && p[px] == '*' {
        px += 1;
    }
    px == p.len()
}

fn matches_any(patterns: &[String], name: &str) -> bool {
    patterns.iter().any(|p| glob_match(p, name))
}

fn open_archive(zip: &Path) -> Result<ZipArchive<File>> {
    let f = File::open(zip)?;
    ZipArchive::new(f).map_err(|e| DnaError::format(e.to_string()))
}

/// zip 6 is built without the zstd feature (pure-Rust policy): method 93
/// entries cannot be decoded through the zip 6 API (no raw-bytes access),
/// so report Unsupported instead of a cryptic zip error.
fn is_zstd_method(method: zip::CompressionMethod) -> bool {
    matches!(method, zip::CompressionMethod::Unsupported(93))
}

fn ensure_supported<R: Read>(entry: &zip::read::ZipFile<'_, R>) -> Result<()> {
    if is_zstd_method(entry.compression()) {
        return Err(DnaError::unsupported(
            "zip: zstd-compressed entry (method 93) requires raw decoding",
        ));
    }
    Ok(())
}

fn copy_entry_to<R: Read>(entry: &mut zip::read::ZipFile<'_, R>, w: &mut dyn Write) -> Result<()> {
    ensure_supported(entry)?;
    io::copy(entry, w)?;
    Ok(())
}

fn copy_raw_zstd_to<R: Read>(entry: &mut zip::read::ZipFile<'_, R>, w: &mut dyn Write) -> Result<()> {
    let mut raw = Vec::new();
    entry.read_to_end(&mut raw)?;
    let mut remaining: &[u8] = &raw;
    loop {
        if remaining.is_empty() {
            break;
        }
        let mut dec = ruzstd::decoding::StreamingDecoder::new(io::Cursor::new(remaining))
            .map_err(|e| DnaError::format(format!("zip: zstd decompress: {e}")))?;
        io::copy(&mut dec, w)
            .map_err(|e| DnaError::format(format!("zip: zstd decompress: {e}")))?;
        let consumed = dec.decoder.bytes_read_from_source() as usize;
        if consumed == 0 || consumed >= remaining.len() {
            break;
        }
        remaining = &remaining[consumed..];
    }
    Ok(())
}

fn copy_index_to<R: Read + io::Seek>(archive: &mut ZipArchive<R>, i: usize, w: &mut dyn Write) -> Result<()> {
    let zstd = {
        let raw = archive
            .by_index_raw(i)
            .map_err(|e| DnaError::format(e.to_string()))?;
        is_zstd_method(raw.compression())
    };
    if zstd {
        let mut raw = archive
            .by_index_raw(i)
            .map_err(|e| DnaError::format(e.to_string()))?;
        copy_raw_zstd_to(&mut raw, w)
    } else {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| DnaError::format(e.to_string()))?;
        copy_entry_to(&mut entry, w)
    }
}

pub fn list(zip: &Path) -> Result<Vec<(String, u64)>> {
    let mut archive = open_archive(zip)?;
    let mut out = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let entry = archive
            .by_index_raw(i)
            .map_err(|e| DnaError::format(e.to_string()))?;
        out.push((entry.name().to_string(), entry.size()));
    }
    Ok(out)
}

pub fn extract_to_writer(zip: &Path, member: &str, w: &mut dyn Write) -> Result<()> {
    let mut archive = open_archive(zip)?;
    let i = match archive.index_for_name(member) {
        Some(i) => i,
        None => {
            return Err(DnaError::format(format!(
                "error: member not found: {}",
                member
            )))
        }
    };
    copy_index_to(&mut archive, i, w)
}

pub fn unzip(zip: &Path, opts: &UnzipOptions) -> Result<usize> {
    let mut archive = open_archive(zip)?;
    let mut count: usize = 0;

    for i in 0..archive.len() {
        let (raw_name, is_dir, unix_mode, rel_opt) = {
            let entry = archive
                .by_index_raw(i)
                .map_err(|e| DnaError::format(e.to_string()))?;
            let raw_name = entry.name().to_string();
            let is_dir = entry.is_dir();
            #[cfg(unix)]
            let unix_mode: Option<u32> = entry.unix_mode();
            #[cfg(not(unix))]
            let unix_mode: Option<u32> = None;
            #[cfg(not(unix))]
            let _ = unix_mode;
            let rel_opt = entry.enclosed_name().map(|p| p.to_path_buf());
            (raw_name, is_dir, unix_mode, rel_opt)
        };
        #[cfg(not(unix))]
        let _ = unix_mode;

        let rel: PathBuf = match rel_opt {
            Some(p) => p,
            None => {
                if !opts.quiet {
                    eprintln!("warning: skipping unsafe path: {}", raw_name);
                }
                continue;
            }
        };

        if is_dir {
            fs::create_dir_all(opts.exdir.join(&rel))?;
            continue;
        }
        if matches_any(&opts.exclude, &raw_name) {
            continue;
        }
        if !opts.include.is_empty() && !matches_any(&opts.include, &raw_name) {
            continue;
        }

        let out_path = opts.exdir.join(&rel);
        let exists = out_path.exists() || out_path.is_symlink();
        if exists {
            match opts.overwrite {
                Some(true) => {}
                Some(false) => continue,
                None => {
                    eprintln!(
                        "warning: {} already exists, skipping",
                        out_path.display()
                    );
                    continue;
                }
            }
        }

        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }

        #[cfg(unix)]
        if let Some(mode) = unix_mode {
            if mode & 0o170000 == 0o120000 {
                let mut target_bytes = Vec::new();
                copy_index_to(&mut archive, i, &mut target_bytes)?;
                let target = String::from_utf8_lossy(&target_bytes).into_owned();
                if out_path.exists() || out_path.is_symlink() {
                    let _ = fs::remove_file(&out_path);
                }
                if !opts.quiet {
                    eprintln!("  inflating: {}", out_path.display());
                }
                std::os::unix::fs::symlink(&target, &out_path)?;
                count += 1;
                continue;
            }
        }

        if !opts.quiet {
            eprintln!("  inflating: {}", out_path.display());
        }
        {
            let mut out_file = File::create(&out_path)?;
            copy_index_to(&mut archive, i, &mut out_file)?;
        }
        #[cfg(unix)]
        if let Some(mode) = unix_mode {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&out_path, fs::Permissions::from_mode(mode & 0o7777));
        }
        count += 1;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    fn make_zip(path: &Path) {
        let f = File::create(path).unwrap();
        let mut zw = ZipWriter::new(f);
        let opts = SimpleFileOptions::default().unix_permissions(0o644);
        zw.start_file("a.txt", opts).unwrap();
        zw.write_all(b"hello a\n").unwrap();
        zw.start_file("b.log", opts).unwrap();
        zw.write_all(b"log data\n").unwrap();
        zw.start_file("sub/c.txt", opts).unwrap();
        zw.write_all(b"hello c\n").unwrap();
        zw.finish().unwrap();
    }

    #[test]
    fn glob_basic() {
        assert!(glob_match("*.txt", "a.txt"));
        assert!(glob_match("*.txt", "sub/c.txt"));
        assert!(!glob_match("*.txt", "b.log"));
        assert!(glob_match("a?txt", "atxt") || glob_match("a?txt", "axtxt"));
        assert!(glob_match("sub/*", "sub/c.txt"));
        assert!(!glob_match("sub/*", "a.txt"));
        assert!(glob_match("*", "anything/at/all"));
    }

    #[test]
    fn unzip_include_exclude() {
        let tmp = tempfile::tempdir().unwrap();
        let zip_path = tmp.path().join("test.zip");
        make_zip(&zip_path);

        let listed = list(&zip_path).unwrap();
        assert_eq!(listed.len(), 3);
        assert_eq!(listed[0].0, "a.txt");

        let exdir = tmp.path().join("out");
        let opts = UnzipOptions {
            overwrite: Some(true),
            quiet: true,
            exdir: exdir.clone(),
            include: vec!["*.txt".to_string()],
            exclude: vec!["sub/*".to_string()],
        };
        let n = unzip(&zip_path, &opts).unwrap();
        assert_eq!(n, 1);
        assert_eq!(fs::read_to_string(exdir.join("a.txt")).unwrap(), "hello a\n");
        assert!(!exdir.join("b.log").exists());
        assert!(!exdir.join("sub/c.txt").exists());

        let mut buf: Vec<u8> = Vec::new();
        extract_to_writer(&zip_path, "sub/c.txt", &mut buf).unwrap();
        assert_eq!(buf, b"hello c\n");
        assert!(extract_to_writer(&zip_path, "nope", &mut buf).is_err());
    }
}
