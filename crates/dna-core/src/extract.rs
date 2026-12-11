use crate::error::{DnaError, Result};
use std::fs;
use std::path::{Path, PathBuf};

fn boot_basename(image: &Path) -> Option<String> {
    let name = image.file_name()?.to_string_lossy().into_owned();
    let mut name = name;
    if let Some(dot) = name.rfind('.') {
        if dot != 0 {
            name.truncate(dot);
        }
    }
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

fn derive_basename(image: &Path) -> String {
    let s = image.to_string_lossy();
    crate::fsmeta::derive_img_basename(&s)
}

fn remove_all_path(target: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(target) {
        Ok(md) => {
            if md.is_dir() && !md.file_type().is_symlink() {
                fs::remove_dir_all(target)
            } else {
                fs::remove_file(target)
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn clean_stale_output(image: &Path, outdir: &Path, fmt: &str) {
    let base_opt = if fmt == "boot" || fmt == "vendor_boot" {
        boot_basename(image)
    } else {
        let b = derive_basename(image);
        if b.is_empty() {
            None
        } else {
            Some(b)
        }
    };
    let base = match base_opt {
        Some(b) if !b.is_empty() => b,
        _ => return,
    };
    let target = outdir.join(&base);
    if let Err(e) = remove_all_path(&target) {
        eprintln!(
            "warning: cannot clean stale output {}: {}",
            target.display(),
            e
        );
    }
}

pub fn write_info_file(image: &Path, outdir: &Path, fmt: &str) {
    let (type_name, need_size) = if fmt == "ext" || fmt == "ext2" || fmt == "ext3" || fmt == "ext4" {
        ("ext", true)
    } else if fmt == "erofs" {
        ("erofs", true)
    } else if fmt == "f2fs" {
        ("f2fs", true)
    } else if fmt == "boot" {
        ("boot", false)
    } else if fmt == "vendor_boot" {
        ("vendor_boot", false)
    } else {
        return;
    };

    let base = derive_basename(image);
    if base.is_empty() {
        eprintln!("warning: cannot derive image basename for _info");
        return;
    }

    let config_dir = outdir.join("config");
    if let Err(_) = fs::create_dir_all(&config_dir) {
        eprintln!("warning: cannot create {} for _info", config_dir.display());
        return;
    }

    let info_path = config_dir.join(format!("{}_info", base));
    let mut content = format!("{}\n", type_name);
    if need_size {
        let size: u64 = if fmt == "erofs" || fmt == "f2fs" {
            let unpacked = outdir.join(&base);
            crate::getsize::dir_size(&unpacked)
        } else {
            fs::metadata(image).map(|m| m.len()).unwrap_or(0)
        };
        content.push_str(&format!("{}\n", size));
    }

    if let Err(_) = fs::write(&info_path, content) {
        eprintln!("warning: cannot open {} for writing", info_path.display());
        return;
    }
}

fn do_extract_inner(image: &Path, outdir: &Path, fmt: &str) -> Result<String> {
    clean_stale_output(image, outdir, fmt);

    if fmt == "ext" || fmt == "ext2" || fmt == "ext3" || fmt == "ext4" {
        crate::ext4::extract::extract(image, outdir)?;
        write_info_file(image, outdir, fmt);
        Ok(fmt.to_string())
    } else if fmt == "erofs" {
        crate::erofs::extract::extract(image, outdir)?;
        write_info_file(image, outdir, fmt);
        Ok(fmt.to_string())
    } else if fmt == "f2fs" {
        crate::f2fs::extract::extract(image, outdir)?;
        write_info_file(image, outdir, fmt);
        Ok(fmt.to_string())
    } else if fmt == "boot" || fmt == "vendor_boot" {
        let rc = crate::bootimg::unpack::unpack_boot(image, Some(outdir), false)?;
        if rc != 0 {
            return Err(DnaError::format(format!(
                "failed to unpack boot image '{}' (code {})",
                image.display(),
                rc
            )));
        }
        write_info_file(image, outdir, fmt);
        Ok(fmt.to_string())
    } else if fmt == "sparse" {
        let mut raw_os = image.as_os_str().to_owned();
        raw_os.push(".raw");
        let raw = PathBuf::from(raw_os);

        let inputs = vec![image.to_path_buf()];
        if let Err(e) = crate::sparse::simg2img(&inputs, &raw) {
            eprintln!(
                "error: failed to convert sparse image '{}' to raw ({})",
                image.display(),
                raw.display()
            );
            let _ = fs::remove_file(&raw);
            return Err(DnaError::format(format!(
                "failed to convert sparse image '{}' to raw ({}): {}",
                image.display(),
                raw.display(),
                e
            )));
        }

        let raw_fmt_result = crate::gettype::gettype(&raw);
        let raw_fmt_str: &str = match &raw_fmt_result {
            Ok(f) => f,
            Err(_) => "",
        };
        if raw_fmt_result.is_err() || raw_fmt_str == "sparse" || raw_fmt_str == "unknown" {
            let shown = if raw_fmt_result.is_err() {
                "(null)"
            } else {
                raw_fmt_str
            };
            eprintln!("error: converted raw has unknown format '{}'", shown);
            let _ = fs::remove_file(&raw);
            return Err(DnaError::format(format!(
                "converted raw has unknown format '{}'",
                shown
            )));
        }
        let raw_fmt = raw_fmt_str.to_string();

        eprintln!("sparse: converted to {}, extracting...", raw.display());
        // Recurse through the public entry point so absolute-path handling
        // and _info writing (with the .raw path, as in C) are identical.
        let inner = extract(&raw, outdir, Some(&raw_fmt))?;
        Ok(inner)
    } else {
        let msg = format!(
            "unsupported format '{}' ({}), cannot extract",
            fmt,
            image.display()
        );
        eprintln!("error: {}", msg);
        Err(DnaError::unsupported(msg))
    }
}

pub fn extract(image: &Path, outdir: &Path, fmt: Option<&str>) -> Result<String> {
    let abs_image = std::path::absolute(image)?;
    let abs_outdir = std::path::absolute(outdir)?;

    let resolved: String = match fmt {
        Some(f) => f.to_string(),
        None => crate::gettype::gettype(&abs_image)?.to_string(),
    };

    do_extract_inner(&abs_image, &abs_outdir, &resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn find_info(outdir: &Path) -> (PathBuf, String) {
        let config = outdir.join("config");
        let mut entries: Vec<PathBuf> = fs::read_dir(&config)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().ends_with("_info"))
                    .unwrap_or(false)
            })
            .collect();
        assert_eq!(entries.len(), 1, "expected exactly one _info file in {:?}", config);
        let path = entries.pop().unwrap();
        let content = fs::read_to_string(&path).unwrap();
        (path, content)
    }

    #[test]
    fn unsupported_raw_file_errs() {
        let td = tempfile::tempdir().unwrap();
        let image = td.path().join("random.img");
        fs::write(&image, b"this is not a known filesystem image at all.....").unwrap();
        let outdir = td.path().join("out");
        fs::create_dir_all(&outdir).unwrap();
        let res = extract(&image, &outdir, None);
        assert!(res.is_err(), "expected Err, got {:?}", res);
    }

    #[test]
    fn write_info_ext_size() {
        let td = tempfile::tempdir().unwrap();
        let image = td.path().join("image.img");
        let data = vec![0xABu8; 123];
        fs::write(&image, &data).unwrap();
        let outdir = td.path().join("out");
        fs::create_dir_all(&outdir).unwrap();

        write_info_file(&image, &outdir, "ext4");

        let base = derive_basename(&image);
        let expected = outdir.join("config").join(format!("{}_info", base));
        assert!(expected.exists());
        let (_p, content) = find_info(&outdir);
        assert_eq!(content, "ext\n123\n");
    }

    #[test]
    fn write_info_boot_single_line() {
        let td = tempfile::tempdir().unwrap();
        let image = td.path().join("boot.img");
        fs::write(&image, b"bootdata").unwrap();
        let outdir = td.path().join("out");
        fs::create_dir_all(&outdir).unwrap();

        write_info_file(&image, &outdir, "boot");

        let (_p, content) = find_info(&outdir);
        assert_eq!(content, "boot\n");
    }

    #[test]
    fn write_info_erofs_dir_size() {
        let td = tempfile::tempdir().unwrap();
        let image = td.path().join("image.img");
        fs::write(&image, b"erofsdata").unwrap();
        let outdir = td.path().join("out");
        fs::create_dir_all(&outdir).unwrap();

        let base = derive_basename(&image);
        let unpacked = outdir.join(&base);
        let sub = unpacked.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("file.txt"), b"hello erofs").unwrap();

        write_info_file(&image, &outdir, "erofs");

        let expected_size = crate::getsize::dir_size(&unpacked);
        let (_p, content) = find_info(&outdir);
        assert_eq!(content, format!("erofs\n{}\n", expected_size));
    }

    #[test]
    fn clean_stale_removes_only_basename() {
        let td = tempfile::tempdir().unwrap();
        let image = td.path().join("image.img");
        fs::write(&image, b"data").unwrap();
        let outdir = td.path().join("out");
        fs::create_dir_all(&outdir).unwrap();

        let base = derive_basename(&image);
        let target = outdir.join(&base);
        fs::create_dir_all(target.join("nested")).unwrap();
        fs::write(target.join("nested").join("junk"), b"junk").unwrap();

        let config = outdir.join("config");
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join("keep"), b"keep").unwrap();

        let other = outdir.join("other");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("keep2"), b"keep2").unwrap();

        clean_stale_output(&image, &outdir, "erofs");

        assert!(!target.exists(), "stale output should be removed");
        assert!(config.join("keep").exists(), "config must be kept");
        assert!(other.join("keep2").exists(), "unrelated dirs must be kept");
    }
}
