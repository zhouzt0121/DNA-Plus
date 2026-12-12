use std::path::PathBuf;

use dna_core::mke2fs::{make_image, parse_hex16, parse_uuid, Mke2fsOptions};

fn usage() {
    eprintln!(
        "Usage: dna mke2fs [options] <src_dir> <output.img> [size]\n\
         \n\
         Build an ext4 image from a directory tree.\n\
         \n\
         Options:\n\
         \x20 -d <dir>            source directory (alternative to positional src)\n\
         \x20 -b <bytes>          block size (1024/2048/4096, default 4096)\n\
         \x20 -L <label>          volume label\n\
         \x20 -U <uuid>           filesystem UUID\n\
         \x20 -T <timestamp>      fixed timestamp (seconds since epoch)\n\
         \x20 -s <size>           image size (e.g. 64M, 1G) or blocks with --blocks\n\
         \x20 -S, --sparse        write Android sparse image\n\
         \x20 --size <size>       image size in bytes (suffix K/M/G/T allowed)\n\
         \x20 --blocks <n>        image size in blocks\n\
         \x20 -I <bytes>          inode size\n\
         \x20 -i <ratio>          inode ratio (bytes per inode)\n\
         \x20 -N <count>          total inode count\n\
         \x20 -m <percent>        reserved blocks percent\n\
         \x20 --mount-point <mp>  mount point for fs_config/file_contexts lookup\n\
         \x20 --fs-config <file>  canned fs_config file\n\
         \x20 --file-contexts <file>\n\
         \x20                     file_contexts file\n\
         \x20 --all-root          force uid/gid 0 for all entries\n\
         \x20 --force-uid <uid>   force uid\n\
         \x20 --force-gid <gid>   force gid\n\
         \x20 --uid-offset <n>    uid offset\n\
         \x20 --gid-offset <n>    gid offset\n\
         \x20 --share-dup         share duplicate blocks\n\
         \x20 -x <path>           exclude path (repeatable)\n\
         \x20 --exclude-regex <re> exclude by regex (repeatable)\n\
         \x20 --hash-seed <hex>   ext4 hash seed (32 hex chars)\n\
         \x20 --last-mounted <mp> s_last_mounted field\n\
         \x20 -t <type>           filesystem type (ext4 only)\n\
         \x20 -h, --help          show this help"
    );
}

fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let (num, mult) = match s.chars().last().unwrap() {
        'K' | 'k' => (&s[..s.len() - 1], 1024u64),
        'M' | 'm' => (&s[..s.len() - 1], 1024u64 * 1024),
        'G' | 'g' => (&s[..s.len() - 1], 1024u64 * 1024 * 1024),
        'T' | 't' => (&s[..s.len() - 1], 1024u64 * 1024 * 1024 * 1024),
        _ => (s, 1u64),
    };
    num.trim().parse::<u64>().ok().map(|n| n.saturating_mul(mult))
}

fn is_size_like(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_digit() || matches!(c, 'K' | 'M' | 'G' | 'T' | 'k' | 'm' | 'g' | 't'))
        && s.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false)
}

pub fn run(args: &[String]) -> i32 {
    if args.is_empty() {
        usage();
        return 1;
    }
    let mut opts = Mke2fsOptions::default();
    let mut src_dir: Option<PathBuf> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut i = 1usize; // args[0] is "mke2fs"

    macro_rules! next_val {
        ($flag:expr) => {
            match args.get(i + 1) {
                Some(v) => {
                    i += 1;
                    v.clone()
                }
                None => {
                    eprintln!("mke2fs: option {} requires an argument", $flag);
                    return 1;
                }
            }
        };
    }

    while i < args.len() {
        let arg = args[i].clone();
        // Split --flag=value and -b4096 attached forms.
        let (flag, attached): (String, Option<String>) = if let Some(rest) = arg.strip_prefix("--") {
            match rest.find('=') {
                Some(eq) => (format!("--{}", &rest[..eq]), Some(rest[eq + 1..].to_string())),
                None => (arg.clone(), None),
            }
        } else if arg.len() > 2 && arg.starts_with('-') && !arg.starts_with("--") {
            // Attached short value, e.g. -b4096, -Llabel, -d/path.
            // Single-char boolean flags (-S, -h) have len == 2 and skip this.
            let c = arg.chars().nth(1).unwrap();
            if matches!(c, 'b' | 'L' | 'U' | 'T' | 'd' | 't' | 'i' | 'I' | 'N' | 'm' | 's' | 'x' | 'o') {
                (format!("-{}", c), Some(arg[2..].to_string()))
            } else {
                (arg.clone(), None)
            }
        } else {
            (arg.clone(), None)
        };

        macro_rules! val {
            () => {
                match &attached {
                    Some(v) => v.clone(),
                    None => next_val!(&flag),
                }
            };
        }

        match flag.as_str() {
            "-h" | "--help" | "-help" => {
                usage();
                return 0;
            }
            "-S" | "--sparse" | "--sparse-image" => opts.sparse = true,
            "--no-sparse" => opts.sparse = false,
            "-s" => {
                // -s <size> when the next token looks like a size, else sparse.
                if attached.is_some() {
                    match parse_size(&val!()) {
                        Some(n) => opts.size_bytes = Some(n),
                        None => {
                            eprintln!("mke2fs: invalid size");
                            return 1;
                        }
                    }
                } else if args.get(i + 1).map(|v| is_size_like(v)).unwrap_or(false) {
                    let v = next_val!("-s");
                    match parse_size(&v) {
                        Some(n) => opts.size_bytes = Some(n),
                        None => {
                            eprintln!("mke2fs: invalid size '{}'", v);
                            return 1;
                        }
                    }
                } else {
                    opts.sparse = true;
                }
            }
            "--size" | "--image-size" => match parse_size(&val!()) {
                Some(n) => opts.size_bytes = Some(n),
                None => {
                    eprintln!("mke2fs: invalid size");
                    return 1;
                }
            },
            "--blocks" | "--blocks-count" | "-B" => match val!().parse::<u64>() {
                Ok(n) => opts.blocks_count = n,
                Err(_) => {
                    eprintln!("mke2fs: invalid block count");
                    return 1;
                }
            },
            "-b" | "--block-size" | "--block_size" => match val!().parse::<u32>() {
                Ok(n) if matches!(n, 1024 | 2048 | 4096) => opts.block_size = n,
                _ => {
                    eprintln!("mke2fs: invalid block size (expected 1024, 2048 or 4096)");
                    return 1;
                }
            },
            "-L" | "--label" | "--volume-label" => opts.label = val!(),
            "-U" | "--uuid" => match parse_uuid(&val!()) {
                Ok(u) => opts.uuid = Some(u),
                Err(e) => {
                    eprintln!("mke2fs: {}", e);
                    return 1;
                }
            },
            "-T" | "--timestamp" | "--time" => match val!().parse::<u64>() {
                Ok(n) => opts.timestamp = Some(n),
                Err(_) => {
                    eprintln!("mke2fs: invalid timestamp");
                    return 1;
                }
            },
            "-d" | "--source" | "--dir" | "--input" | "--src" => src_dir = Some(PathBuf::from(val!())),
            "-t" | "--type" | "--fs-type" | "--filesystem" => {
                let t = val!();
                if t != "ext4" {
                    eprintln!("mke2fs: unsupported filesystem type '{}' (only ext4)", t);
                    return 1;
                }
            }
            "-I" | "--inode-size" => match val!().parse::<u16>() {
                Ok(n) => opts.inode_size = n,
                Err(_) => {
                    eprintln!("mke2fs: invalid inode size");
                    return 1;
                }
            },
            "-i" | "--inode-ratio" => match val!().parse::<u32>() {
                Ok(n) => {
                    // Small values (128/256/512) are inode sizes in some
                    // callers; large values are bytes-per-inode ratios.
                    if n <= 1024 {
                        opts.inode_size = n as u16;
                    } else {
                        opts.inode_ratio = n;
                    }
                }
                Err(_) => {
                    eprintln!("mke2fs: invalid inode ratio");
                    return 1;
                }
            },
            "-N" | "--inodes-count" | "--inodes" => match val!().parse::<u32>() {
                Ok(n) => opts.inodes_count = Some(n),
                Err(_) => {
                    eprintln!("mke2fs: invalid inode count");
                    return 1;
                }
            },
            "-m" | "--reserved-percent" | "--reserved" => match val!().parse::<f64>() {
                Ok(n) => opts.reserved_percent = n,
                Err(_) => {
                    eprintln!("mke2fs: invalid reserved percent");
                    return 1;
                }
            },
            "-o" | "--mount-point" | "--mount_point" => opts.mount_point = val!(),
            "--last-mounted" => opts.last_mounted = val!(),
            "--fs-config" | "--fs_config" | "--file-config" => opts.fs_config = Some(PathBuf::from(val!())),
            "--file-contexts" | "--file_contexts" | "--contexts" | "--selinux-contexts" => {
                opts.file_contexts = Some(PathBuf::from(val!()))
            }
            "--all-root" => opts.all_root = true,
            "--force-uid" | "--uid" => match val!().parse::<u32>() {
                Ok(n) => opts.force_uid = Some(n),
                Err(_) => {
                    eprintln!("mke2fs: invalid uid");
                    return 1;
                }
            },
            "--force-gid" | "--gid" => match val!().parse::<u32>() {
                Ok(n) => opts.force_gid = Some(n),
                Err(_) => {
                    eprintln!("mke2fs: invalid gid");
                    return 1;
                }
            },
            "--uid-offset" => match val!().parse::<u32>() {
                Ok(n) => opts.uid_offset = n,
                Err(_) => {
                    eprintln!("mke2fs: invalid uid offset");
                    return 1;
                }
            },
            "--gid-offset" => match val!().parse::<u32>() {
                Ok(n) => opts.gid_offset = n,
                Err(_) => {
                    eprintln!("mke2fs: invalid gid offset");
                    return 1;
                }
            },
            "--share-dup" | "--share-duplicates" | "--dedup" => opts.share_dup = true,
            "-x" | "--exclude" | "--exclude-path" => opts.exclude_paths.push(val!()),
            "--exclude-regex" | "--exclude-regexp" => opts.exclude_regex.push(val!()),
            "--hash-seed" | "--seed" => match parse_hex16(&val!()) {
                Ok(s) => opts.hash_seed = Some(s),
                Err(e) => {
                    eprintln!("mke2fs: {}", e);
                    return 1;
                }
            },
            "--lost-found-mode" => match val!().parse::<u32>() {
                Ok(n) => opts.lost_found_mode = n,
                Err(_) => {
                    eprintln!("mke2fs: invalid lost+found mode");
                    return 1;
                }
            },
            "--lost-found-uid" => match val!().parse::<u32>() {
                Ok(n) => opts.lost_found_uid = n,
                Err(_) => {
                    eprintln!("mke2fs: invalid lost+found uid");
                    return 1;
                }
            },
            "--lost-found-gid" => match val!().parse::<u32>() {
                Ok(n) => opts.lost_found_gid = n,
                Err(_) => {
                    eprintln!("mke2fs: invalid lost+found gid");
                    return 1;
                }
            },
            "--preserve-mtime" | "-p" => {
                // fstree always preserves source mtimes unless -T is given;
                // accepted for compatibility, no state change needed.
            }
            _ if flag.starts_with('-') && flag.len() > 1 => {
                eprintln!("mke2fs: unknown option '{}'", flag);
                usage();
                return 1;
            }
            _ => positional.push(arg.clone()),
        }
        i += 1;
    }

    // Capture whether -d was given *before* moving src_dir into (src, out).
    // Previously `if src_dir.is_some()` after the move caused E0382.
    let has_src_dir = src_dir.is_some();
    let (src, out): (PathBuf, PathBuf) = if let Some(d) = src_dir {
        match positional.first() {
            Some(o) => (d, PathBuf::from(o)),
            None => {
                eprintln!("mke2fs: missing output image");
                usage();
                return 1;
            }
        }
    } else {
        if positional.len() < 2 {
            eprintln!("mke2fs: missing source directory and/or output image");
            usage();
            return 1;
        }
        (PathBuf::from(&positional[0]), PathBuf::from(&positional[1]))
    };

    // Optional trailing positional size: <src> <out> <size>.
    let size_pos_index = if has_src_dir { 1 } else { 2 };
    if let Some(sz) = positional.get(size_pos_index) {
        if opts.size_bytes.is_none() && opts.blocks_count == 0 {
            match parse_size(sz) {
                Some(n) => opts.size_bytes = Some(n),
                None => {
                    eprintln!("mke2fs: invalid size '{}'", sz);
                    return 1;
                }
            }
        }
    }

    if !src.is_dir() {
        eprintln!("mke2fs: '{}' is not a directory", src.display());
        return 1;
    }
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                eprintln!("mke2fs: cannot create '{}': {}", parent.display(), e);
                return 1;
            }
        }
    }

    match make_image(&src, &out, &opts) {
        Ok(stats) => {
            eprintln!(
                "mke2fs: {} blocks ({} used), {} inodes ({} used), {} group(s)",
                stats.blocks_count, stats.blocks_used, stats.inodes_count, stats.inodes_used, stats.groups
            );
            0
        }
        Err(e) => {
            eprintln!("mke2fs: {}", e);
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    // dna-cli has no `tempfile` dev-dependency (only dna-core does), so
    // CLI tests build their own uniquely-named temp directory.
    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "dna-mke2fs-test-{}-{}-{}",
            std::process::id(),
            tag,
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn find_file(root: &Path, rel: &str) -> Option<PathBuf> {
        let direct = root.join(rel);
        if direct.exists() {
            return Some(direct);
        }
        let mut stack = vec![root.to_path_buf()];
        while let Some(d) = stack.pop() {
            for entry in fs::read_dir(&d).ok()? {
                let entry = entry.ok()?;
                let p = entry.path();
                if p.is_dir() && !p.is_symlink() {
                    stack.push(p);
                } else if p.ends_with(rel) {
                    return Some(p);
                }
            }
        }
        None
    }

    fn find_in_dir(reader: &dna_core::ext4::reader::Ext4Reader, dir_ino: u32, name: &str) -> u32 {
        let inode = reader.read_inode(dir_ino).unwrap();
        for e in reader.read_dir_ino(dir_ino, &inode).unwrap() {
            if e.name == name {
                return e.inode;
            }
        }
        panic!("'{}' not found in directory inode {}", name, dir_ino);
    }

    fn build_src(base: &Path) -> PathBuf {
        let src = base.join("src");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("hello.txt"), b"hello ext4\n").unwrap();
        fs::write(src.join("sub/inner.bin"), vec![7u8; 5000]).unwrap();
        fs::write(src.join("empty"), b"").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(src.join("hello.txt"), fs::Permissions::from_mode(0o640)).unwrap();
            fs::set_permissions(src.join("sub"), fs::Permissions::from_mode(0o751)).unwrap();
            std::os::unix::fs::symlink("hello.txt", src.join("link")).unwrap();
            fs::hard_link(src.join("hello.txt"), src.join("hello2.txt")).unwrap();
        }
        src
    }

    #[test]
    fn roundtrip_build_and_extract() {
        let td = temp_dir("roundtrip");
        let src = build_src(&td);
        let img = td.join("out.img");

        let fsconfig = td.join("fs_config");
        fs::write(
            &fsconfig,
            "system 0 0 0755\nsystem/sub 0 2000 0751\nsystem/hello.txt 1000 1001 0640\n",
        )
        .unwrap();
        let contexts = td.join("file_contexts");
        fs::write(
            &contexts,
            "/system(/.*)? u:object_r:system_file:s0\n/system/hello.txt u:object_r:hello_file:s0\n",
        )
        .unwrap();

        let args: Vec<String> = vec![
            "mke2fs".into(),
            "--mount-point".into(),
            "/system".into(),
            "--fs-config".into(),
            fsconfig.to_string_lossy().into_owned(),
            "--file-contexts".into(),
            contexts.to_string_lossy().into_owned(),
            "-b".into(),
            "4096".into(),
            "-L".into(),
            "testlabel".into(),
            "-T".into(),
            "1700000000".into(),
            src.to_string_lossy().into_owned(),
            img.to_string_lossy().into_owned(),
        ];
        assert_eq!(run(&args), 0, "mke2fs run failed");
        assert!(img.exists());

        // Metadata checks through the reader.
        let reader = dna_core::ext4::reader::Ext4Reader::open(&img).unwrap();
        let sb = reader.superblock();
        assert_eq!(sb.magic, dna_core::ext4::EXT4_SUPER_MAGIC);
        assert_eq!(reader.block_size(), 4096);
        let label: String = sb.volume_name.iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
        assert_eq!(label, "testlabel");

        let hello_ino = find_in_dir(&reader, 2, "hello.txt");
        let hello = reader.read_inode(hello_ino).unwrap();
        assert_eq!(hello.uid, 1000);
        assert_eq!(hello.gid, 1001);
        assert_eq!(hello.mode & 0o7777, 0o640);
        assert_eq!(hello.mtime, 1700000000);
        let (selinux, _) = reader.security(hello_ino, &hello);
        assert_eq!(selinux.as_deref(), Some("u:object_r:hello_file:s0"));

        #[cfg(unix)]
        {
            let hello2_ino = find_in_dir(&reader, 2, "hello2.txt");
            assert_eq!(hello_ino, hello2_ino, "hard links must share an inode");
            let link_ino = find_in_dir(&reader, 2, "link");
            let link = reader.read_inode(link_ino).unwrap();
            assert!(link.is_symlink());
            assert_eq!(reader.read_symlink(link_ino, &link).unwrap(), "hello.txt");
        }

        let sub_ino = find_in_dir(&reader, 2, "sub");
        let inner_ino = find_in_dir(&reader, sub_ino, "inner.bin");
        let inner = reader.read_inode(inner_ino).unwrap();
        assert_eq!(reader.read_all_ino(inner_ino, &inner).unwrap(), vec![7u8; 5000]);

        // Extract back and compare contents.
        let outdir = td.join("extracted");
        dna_core::ext4::extract::extract(&img, &outdir).unwrap();
        let hello_path = find_file(&outdir, "hello.txt").expect("extracted hello.txt");
        assert_eq!(fs::read(&hello_path).unwrap(), b"hello ext4\n");
        let inner_path = find_file(&outdir, "sub/inner.bin").expect("extracted inner.bin");
        assert_eq!(fs::read(&inner_path).unwrap(), vec![7u8; 5000]);
        let empty_path = find_file(&outdir, "empty").expect("extracted empty");
        assert_eq!(fs::read(&empty_path).unwrap().len(), 0);

        let _ = fs::remove_dir_all(&td);
    }

    #[test]
    fn sparse_output_roundtrip() {
        let td = temp_dir("sparse");
        let src = build_src(&td);
        let img = td.join("sparse.img");
        let args: Vec<String> = vec![
            "mke2fs".into(),
            "--sparse".into(),
            "-T".into(),
            "1700000000".into(),
            src.to_string_lossy().into_owned(),
            img.to_string_lossy().into_owned(),
        ];
        assert_eq!(run(&args), 0);
        let head = fs::read(&img).unwrap();
        assert_eq!(&head[..4], &[0x3A, 0xFF, 0x26, 0xED], "sparse magic");

        let raw = td.join("raw.img");
        dna_core::sparse::simg2img(&[img.clone()], &raw).unwrap();
        let outdir = td.join("extracted");
        dna_core::ext4::extract::extract(&raw, &outdir).unwrap();
        let hello_path = find_file(&outdir, "hello.txt").expect("extracted hello.txt");
        assert_eq!(fs::read(&hello_path).unwrap(), b"hello ext4\n");
        let _ = fs::remove_dir_all(&td);
    }

    #[test]
    fn explicit_size_and_uuid() {
        let td = temp_dir("size");
        let src = build_src(&td);
        let img = td.join("sized.img");
        let args: Vec<String> = vec![
            "mke2fs".into(),
            "-b".into(),
            "4096".into(),
            "-U".into(),
            "12345678-1234-1234-1234-123456789abc".into(),
            "--size".into(),
            "32M".into(),
            "-d".into(),
            src.to_string_lossy().into_owned(),
            img.to_string_lossy().into_owned(),
        ];
        assert_eq!(run(&args), 0);
        assert_eq!(fs::metadata(&img).unwrap().len(), 32 * 1024 * 1024);
        let reader = dna_core::ext4::reader::Ext4Reader::open(&img).unwrap();
        assert_eq!(reader.superblock().uuid[0], 0x12);
        assert_eq!(reader.superblock().uuid[15], 0xbc);
        let _ = fs::remove_dir_all(&td);
    }
}
