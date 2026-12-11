//! Directory size with `du -sb` semantics.

use std::collections::HashSet;
use std::path::Path;

pub fn dir_size(path: &Path) -> u64 {
    let mut total: u64 = 0;
    #[cfg(unix)]
    let mut seen: HashSet<(u64, u64)> = HashSet::new();

    for entry in walkdir::WalkDir::new(path).follow_links(false) {
        let entry = match entry {
            Ok(e) => e,
            Err(err) => {
                if let Some(p) = err.path() {
                    eprintln!("getsize: {}: {}", p.display(), err);
                } else {
                    eprintln!("getsize: {}: {}", path.display(), err);
                }
                continue;
            }
        };
        let p = entry.path();
        let md = match std::fs::symlink_metadata(p) {
            Ok(m) => m,
            Err(err) => {
                eprintln!("getsize: {}: {}", p.display(), err);
                continue;
            }
        };
        let ft = md.file_type();
        if !(ft.is_file() || ft.is_symlink()) {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if md.nlink() > 1 && !seen.insert((md.dev(), md.ino())) {
                continue;
            }
        }
        total = total.saturating_add(md.len());
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;

    #[test]
    fn empty_dir() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(dir_size(dir.path()), 0);
    }

    #[test]
    fn sums_files_recursively() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a"), b"12345").unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        let mut f = fs::File::create(dir.path().join("sub/b")).unwrap();
        f.write_all(b"123").unwrap();
        assert_eq!(dir_size(dir.path()), 8);
    }

    #[test]
    fn single_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a");
        fs::write(&p, b"1234").unwrap();
        assert_eq!(dir_size(&p), 4);
    }

    #[test]
    fn nonexistent_is_zero() {
        assert_eq!(dir_size(Path::new("/nonexistent-dna-plus-path")), 0);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_counts_own_size_not_target() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("target"), b"1234567890").unwrap();
        std::os::unix::fs::symlink("target", dir.path().join("link")).unwrap();
        // target (10) + symlink itself (len("target") = 6)
        assert_eq!(dir_size(dir.path()), 10 + 6);
    }

    #[cfg(unix)]
    #[test]
    fn hardlink_counted_once() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a");
        fs::write(&p, b"1234567").unwrap();
        fs::hard_link(&p, dir.path().join("b")).unwrap();
        assert_eq!(dir_size(dir.path()), 7);
    }
}
