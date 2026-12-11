//! Port of DNA's `extract_erofs.c`: extract an EROFS image into
//! `<outdir>/<basename>/` plus Android fs_config / file_contexts
//! metadata under `<outdir>/config/` via `crate::fsmeta::ConfigWriter`.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::os::unix::fs::{symlink as unix_symlink, PermissionsExt};

use crate::erofs::reader::{ErofsReader, Inode};
use crate::fsmeta::{derive_img_basename, ConfigWriter, Style};
use crate::{DnaError, Result};

struct Ctx<'a> {
    reader: &'a ErofsReader,
    hardlinks: HashMap<u64, PathBuf>,
    umask: u32,
    corrupted: bool,
}

pub fn extract(image: &Path, outdir: &Path) -> Result<()> {
    let reader = ErofsReader::open(image)?;

    // fsmeta helpers take &str; adapt the &Path caller here.
    let image_str = image.to_string_lossy().into_owned();
    let basename = derive_img_basename(&image_str);
    if basename.is_empty() {
        return Err(DnaError::invalid(format!(
            "erofs_extract: cannot derive image base name from {}",
            image.display()
        )));
    }
    let mount = basename.clone();

    fs::create_dir_all(outdir).map_err(DnaError::Io)?;
    let config_dir = outdir.join("config");
    fs::create_dir_all(&config_dir).map_err(DnaError::Io)?;
    let out_root = outdir.join(&basename);
    fs::create_dir_all(&out_root).map_err(DnaError::Io)?;

    let mut writer = ConfigWriter::create(&config_dir, &basename, &mount, Style::Erofs)
        .map_err(|e| DnaError::other(format!("erofs_extract: {e}")))?;

    let umask = read_umask();
    let mut ctx = Ctx {
        reader: &reader,
        hardlinks: HashMap::new(),
        umask,
        corrupted: false,
    };

    if reader.superblock().has_fragments() && reader.packed_nid() > 0 {
        match reader.read_inode(reader.packed_nid()) {
            Ok(ino) => {
                if let Err(e) = reader.read_all(&ino) {
                    eprintln!("erofs_extract: failed to verify packed file: {e}");
                    ctx.corrupted = true;
                }
            }
            Err(e) => {
                eprintln!("erofs_extract: failed to read packed inode: {e}");
                ctx.corrupted = true;
            }
        }
    }

    let root_nid = reader.root_nid();
    if let Err(e) = check_inode(&mut ctx, &mut writer, root_nid, root_nid, &out_root, "") {
        eprintln!("erofs_extract: {e}");
        ctx.corrupted = true;
    }

    let _ = writer.finish();
    if ctx.corrupted {
        return Err(DnaError::other(
            "erofs_extract: failed to extract filesystem",
        ));
    }
    Ok(())
}

fn check_inode(
    ctx: &mut Ctx,
    writer: &mut ConfigWriter,
    pnid: u64,
    nid: u64,
    extract_path: &Path,
    cfg_path: &str,
) -> Result<()> {
    let _ = pnid;
    let inode = ctx.reader.read_inode(nid)?;

    if ctx.reader.is_packed_inode(nid) {
        let _ = ctx.reader.read_all(&inode)?;
        return Ok(());
    }

    extract_inode(ctx, &inode, extract_path)?;

    let (label, caps) = ctx.reader.security(&inode);
    let _ = writer.record(
        cfg_path,
        inode.uid,
        inode.gid,
        (inode.mode & 0o777) as u32,
        caps,
        label.as_deref(),
    );

    let mut first_err: Option<DnaError> = None;
    if inode.is_dir() {
        match ctx.reader.read_dir(&inode) {
            Ok(entries) => {
                for entry in entries {
                    let child_path = extract_path.join(&entry.name);
                    let child_cfg = format!("{cfg_path}/{}", entry.name);
                    if let Err(e) = check_inode(
                        ctx,
                        writer,
                        nid,
                        entry.nid,
                        &child_path,
                        &child_cfg,
                    ) {
                        eprintln!(
                            "erofs_extract: {}: {}",
                            child_path.display(),
                            e
                        );
                        ctx.corrupted = true;
                        if first_err.is_none() {
                            first_err = Some(e);
                        }
                    }
                }
            }
            Err(e) => {
                eprintln!("erofs_extract: {}: {e}", extract_path.display());
                ctx.corrupted = true;
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
    }

    set_attributes(ctx, &inode, extract_path);

    match first_err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

fn extract_inode(ctx: &mut Ctx, inode: &Inode, path: &Path) -> Result<()> {
    if inode.nlink > 1 && !inode.is_dir() {
        if let Some(old) = ctx.hardlinks.get(&inode.nid).cloned() {
            match fs::hard_link(&old, path) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    eprintln!(
                        "erofs_extract: failed to extract hard link: {} ({e})",
                        path.display()
                    );
                    return Err(DnaError::Io(e));
                }
            }
        }
    }

    let kind = inode.mode & 0o170000;
    match kind {
        0o040000 => {
            let _ = ctx.reader.read_all(inode)?;
            create_dir_0700(path)?;
        }
        0o100000 => {
            create_file_0700(path)?;
            let mut f = fs::OpenOptions::new()
                .write(true)
                .open(path)
                .map_err(DnaError::Io)?;
            let res = ctx.reader.read_file_to(inode, &mut f);
            let _ = f.flush();
            res?;
        }
        0o120000 => {
            let _ = ctx.reader.read_all(inode)?;
            let target = ctx.reader.read_symlink(inode)?;
            create_symlink(&target, path)?;
        }
        0o020000 | 0o060000 | 0o010000 | 0o140000 => {
            let _ = ctx.reader.read_all(inode)?;
        }
        _ => {
            let _ = ctx.reader.read_all(inode)?;
        }
    }

    if inode.nlink > 1 && !inode.is_dir() && path.is_file() {
        ctx.hardlinks.insert(inode.nid, path.to_path_buf());
    }
    Ok(())
}

fn create_dir_0700(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Ok(()) => {
            set_mode_0700(path);
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let md = fs::symlink_metadata(path).map_err(DnaError::Io)?;
            if !md.is_dir() {
                return Err(DnaError::format(format!(
                    "erofs_extract: path is not a directory: {}",
                    path.display()
                )));
            }
            set_mode_0700(path);
            Ok(())
        }
        Err(e) => Err(DnaError::Io(e)),
    }
}

fn set_mode_0700(path: &Path) {
    #[cfg(unix)]
    {
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn create_file_0700(path: &Path) -> Result<()> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o700);
    }
    opts.open(path).map_err(DnaError::Io)?;
    Ok(())
}

fn create_symlink(target: &str, path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        unix_symlink(target, path).map_err(DnaError::Io)?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        eprintln!(
            "erofs_extract: warning: symlinks unsupported on this platform, writing text file {} -> {}",
            path.display(),
            target
        );
        fs::write(path, target.as_bytes()).map_err(DnaError::Io)?;
        Ok(())
    }
}

fn set_attributes(ctx: &Ctx, inode: &Inode, path: &Path) {
    if inode.is_symlink() {
        return;
    }
    #[cfg(unix)]
    {
        // inode.mode is u16, ctx.umask is u32: widen before masking.
        let mode = ((inode.mode & 0o7777) as u32) & !ctx.umask & 0o7777u32;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    {
        let _ = (ctx, inode, path);
    }
}

fn read_umask() -> u32 {
    if let Ok(status) = fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("Umask:") {
                if let Ok(v) = u32::from_str_radix(rest.trim(), 8) {
                    return v;
                }
            }
        }
    }
    0o022
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::erofs::test_image;

    #[test]
    fn extract_image_and_configs() {
        let tmp = tempfile::tempdir().unwrap();
        let image = tmp.path().join("test.erofs");
        fs::write(&image, test_image::build()).unwrap();
        let outdir = tmp.path().join("out");

        extract(&image, &outdir).unwrap();

        let roots: Vec<PathBuf> = fs::read_dir(&outdir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_dir() && p.file_name().map(|n| n != "config").unwrap_or(true))
            .collect();
        assert_eq!(roots.len(), 1, "expected one extracted root: {roots:?}");
        let root = &roots[0];

        assert_eq!(
            fs::read(root.join("plain_file")).unwrap(),
            test_image::plain_content()
        );
        assert_eq!(
            fs::read(root.join("inline_file")).unwrap(),
            test_image::INLINE_CONTENT
        );
        assert_eq!(
            fs::read(root.join("chunk_file")).unwrap(),
            test_image::chunk_content()
        );
        assert_eq!(
            fs::read(root.join("subdir").join("inner.txt")).unwrap(),
            test_image::INNER_CONTENT
        );

        #[cfg(unix)]
        {
            let target = fs::read_link(root.join("symlink")).unwrap();
            assert_eq!(target.to_string_lossy(), test_image::SYMLINK_TARGET);
        }

        let config_dir = outdir.join("config");
        let mut fs_config = None;
        let mut file_contexts = None;
        for entry in fs::read_dir(&config_dir).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with("_fs_config") {
                fs_config = Some(fs::read_to_string(entry.path()).unwrap());
            } else if name.ends_with("_file_contexts") {
                file_contexts = Some(fs::read_to_string(entry.path()).unwrap());
            }
        }
        let fs_config = fs_config.expect("fs_config file missing");
        let file_contexts = file_contexts.expect("file_contexts file missing");

        assert!(fs_config.contains("/ 1000 1000 0755"), "fs_config:\n{fs_config}");
        assert!(
            fs_config.contains("/plain_file 1000 1000 0644"),
            "fs_config:\n{fs_config}"
        );
        assert!(
            fs_config.contains("/inline_file 1000 1000 0600"),
            "fs_config:\n{fs_config}"
        );
        assert!(
            fs_config.contains("/subdir/inner.txt 1000 1000 0644"),
            "fs_config:\n{fs_config}"
        );
        assert!(
            file_contexts.contains(test_image::SELINUX_LABEL),
            "file_contexts:\n{file_contexts}"
        );
        assert!(
            file_contexts.contains("/inline_file"),
            "file_contexts:\n{file_contexts}"
        );
    }
}
