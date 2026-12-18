//! `dna mkerofs` — build an EROFS image, mirroring mkfs.erofs options
//! as used by dna-tools:
//!
//!   dna mkerofs [-z <alg>[,level]] [-C <pcluster bytes>]
//!               [--fs-config-file <file>] [--file-contexts <file>]
//!               [--mount-point <path>] [-T <timestamp>] [-U <uuid>]
//!               [-x <xattr level>] <output.img> <source dir>

use dna_core::mkerofs::{parse_compression, parse_uuid, MkerofsOptions};

fn print_usage() {
    eprint!(
        "Usage: dna mkerofs [options] <output.img> <source dir>\n\
         \n\
         options:\n\
         \x20 -z <alg>[,level]   compression: lz4|lz4hc|lzma|deflate|zstd\n\
         \x20 -C <bytes>         pcluster size in bytes\n\
         \x20 --fs-config-file <file>\n\
         \x20 --file-contexts <file>\n\
         \x20 --mount-point <path>\n\
         \x20 -T <timestamp>      fixed build timestamp\n\
         \x20 -U <uuid>           filesystem uuid\n\
         \x20 -x <level>          xattr level (0 = drop xattrs)\n\
         \x20 -L <label>          volume label\n\
         \x20 -h                  this help\n"
    );
}

fn err_exit(args: &[String], msg: &str) -> i32 {
    eprintln!("{}: {}", args.first().map(|s| s.as_str()).unwrap_or("mkerofs"), msg);
    print_usage();
    1
}

/// Value for a short option: attached (`-zfoo`) or the next argument.
fn short_value(
    args: &[String],
    rest: &[String],
    i: &mut usize,
    arg: &str,
) -> std::result::Result<String, String> {
    if arg.len() > 2 {
        return Ok(arg[2..].to_string());
    }
    *i += 1;
    if *i >= rest.len() {
        return Err(format!("option '{}' requires an argument", &arg[..2]));
    }
    let _ = args;
    Ok(rest[*i].clone())
}

fn long_value(
    rest: &[String],
    i: &mut usize,
    arg: &str,
    inline: Option<&str>,
    name: &str,
) -> std::result::Result<String, String> {
    if let Some(v) = inline {
        return Ok(v.to_string());
    }
    let _ = arg;
    *i += 1;
    if *i >= rest.len() {
        return Err(format!("option '{}' requires an argument", name));
    }
    Ok(rest[*i].clone())
}

pub fn run(args: &[String]) -> i32 {
    let rest: Vec<String> = args.iter().skip(1).cloned().collect();
    let mut opts = MkerofsOptions::new();
    let mut positional: Vec<String> = Vec::new();

    let mut i = 0usize;
    while i < rest.len() {
        let arg = rest[i].clone();

        if arg == "--" {
            positional.extend(rest[i + 1..].iter().cloned());
            break;
        } else if arg == "-h" || arg == "--help" {
            print_usage();
            return 0;
        } else if let Some(long) = arg.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (long, None),
            };
            let value = match name {
                "fs-config-file" | "file-contexts" | "mount-point" | "timestamp"
                | "uuid" | "xattr-level" | "label" | "compress" | "pcluster" => {
                    match long_value(&rest, &mut i, &arg, inline, name) {
                        Ok(v) => v,
                        Err(e) => return err_exit(args, &e),
                    }
                }
                _ => return err_exit(args, &format!("unknown option '--{name}'")),
            };
            match name {
                "fs-config-file" => opts.fs_config_file = Some(value.into()),
                "file-contexts" => opts.file_contexts = Some(value.into()),
                "mount-point" => opts.mount_point = Some(value),
                "timestamp" => match value.parse::<u64>() {
                    Ok(t) => opts.timestamp = Some(t),
                    Err(_) => return err_exit(args, &format!("bad timestamp '{value}'")),
                },
                "uuid" => match parse_uuid(&value) {
                    Ok(u) => opts.uuid = Some(u),
                    Err(e) => return err_exit(args, &e.to_string()),
                },
                "xattr-level" => match value.parse::<u32>() {
                    Ok(v) => opts.xattr_level = Some(v),
                    Err(_) => return err_exit(args, &format!("bad xattr level '{value}'")),
                },
                "label" => opts.volume_name = Some(value),
                "compress" => match parse_compression(&value) {
                    Ok(c) => opts.compression = c,
                    Err(e) => return err_exit(args, &e.to_string()),
                },
                "pcluster" => match value.parse::<u32>() {
                    Ok(v) => opts.pcluster_bytes = Some(v),
                    Err(_) => return err_exit(args, &format!("bad pcluster size '{value}'")),
                },
                _ => unreachable!(),
            }
        } else if arg.starts_with('-') && arg.len() > 1 {
            let opt = arg[1..].chars().next().unwrap();
            match opt {
                'h' => {
                    print_usage();
                    return 0;
                }
                'z' | 'C' | 'T' | 'U' | 'x' | 'L' => {
                    let value = match short_value(args, &rest, &mut i, &arg) {
                        Ok(v) => v,
                        Err(e) => return err_exit(args, &e),
                    };
                    match opt {
                        'z' => match parse_compression(&value) {
                            Ok(c) => opts.compression = c,
                            Err(e) => return err_exit(args, &e.to_string()),
                        },
                        'C' => match value.parse::<u32>() {
                            Ok(v) => opts.pcluster_bytes = Some(v),
                            Err(_) => {
                                return err_exit(args, &format!("bad pcluster size '{value}'"))
                            }
                        },
                        'T' => match value.parse::<u64>() {
                            Ok(t) => opts.timestamp = Some(t),
                            Err(_) => {
                                return err_exit(args, &format!("bad timestamp '{value}'"))
                            }
                        },
                        'U' => match parse_uuid(&value) {
                            Ok(u) => opts.uuid = Some(u),
                            Err(e) => return err_exit(args, &e.to_string()),
                        },
                        'x' => match value.parse::<u32>() {
                            Ok(v) => opts.xattr_level = Some(v),
                            Err(_) => {
                                return err_exit(args, &format!("bad xattr level '{value}'"))
                            }
                        },
                        'L' => opts.volume_name = Some(value),
                        _ => unreachable!(),
                    }
                }
                _ => return err_exit(args, &format!("unknown option '-{opt}'")),
            }
        } else {
            positional.push(arg);
        }
        i += 1;
    }

    if positional.len() != 2 {
        return err_exit(
            args,
            &format!(
                "expected <output.img> <source dir>, got {} argument(s)",
                positional.len()
            ),
        );
    }

    let output = std::path::PathBuf::from(&positional[0]);
    let source = std::path::PathBuf::from(&positional[1]);

    match dna_core::mkerofs::make_erofs(&source, &output, &opts) {
        Ok(stats) => {
            // The scanner applies `fs_config` to the entries below the
            // source directory but leaves the root node at the source
            // directory's owner (uid 0 / gid 0 for a root checkout).
            // Apply the root entry ("/", "" or "<mount>/") to the root
            // inode so the image matches the config.
            if let Some(cfg) = opts.fs_config_file.as_ref() {
                let mount = opts.mount_point.clone().unwrap_or_else(|| "/".to_string());
                if let Err(e) =
                    dna_core::erofs::writer::tree::apply_root_owner_from_fs_config(
                        &output, cfg, &mount,
                    )
                {
                    eprintln!(
                        "{}: {}",
                        args.first().map(|s| s.as_str()).unwrap_or("mkerofs"),
                        e
                    );
                    return 1;
                }
            }
            eprintln!(
                "mkerofs: wrote {} ({} inodes, {} blocks)",
                output.display(),
                stats.inodes,
                stats.blocks
            );
            0
        }
        Err(e) => {
            eprintln!(
                "{}: {}",
                args.first().map(|s| s.as_str()).unwrap_or("mkerofs"),
                e
            );
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    fn collect(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        fn walk(d: &Path, base: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
            for e in std::fs::read_dir(d).unwrap() {
                let e = e.unwrap();
                let p = e.path();
                // Normalize relative paths to `/`-separated keys on every
                // platform. On Windows `to_string_lossy()` on a `Path`
                // yields `\` separators (e.g. `sub\nested.txt`), which
                // would not match the `/`-separated keys asserted below
                // (`sub/nested.txt`, `sub/`). Joining the path components
                // with `/` is a no-op equivalent on Unix and correct on
                // Windows.
                let rel = p
                    .strip_prefix(base)
                    .unwrap()
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                let ft = e.file_type().unwrap();
                if ft.is_dir() {
                    out.insert(format!("{rel}/"), Vec::new());
                    walk(&p, base, out);
                } else if ft.is_symlink() {
                    let t = std::fs::read_link(&p).unwrap();
                    out.insert(
                        format!("link:{rel}"),
                        t.to_string_lossy().into_owned().into_bytes(),
                    );
                } else if ft.is_file() {
                    out.insert(rel, std::fs::read(&p).unwrap());
                }
            }
        }
        walk(dir, dir, &mut out);
        out
    }

    fn temp_base(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base = std::env::temp_dir().join(format!(
            "dna-mkerofs-cli-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    #[test]
    fn mkerofs_roundtrip_via_cli() {
        let base = temp_base("roundtrip");
        let src = base.join("src");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("hello.txt"), b"hello erofs").unwrap();
        std::fs::write(src.join("sub/nested.txt"), b"nested content").unwrap();
        std::fs::write(src.join("empty"), b"").unwrap();

        // Large enough to exercise the compressed-file path.
        let mut big = Vec::new();
        while big.len() < 128 * 1024 {
            big.extend_from_slice(b"compressible-pattern-0123456789");
        }
        big.truncate(128 * 1024);
        std::fs::write(src.join("big.bin"), &big).unwrap();

        #[cfg(unix)]
        std::os::unix::fs::symlink("hello.txt", src.join("link")).unwrap();

        let img = base.join("out.img");
        let args: Vec<String> = [
            "mkerofs",
            "-z",
            "lz4",
            "-C",
            "65536",
            "-T",
            "1700000000",
            "-U",
            "12345678-9abc-def0-1234-56789abcdef0",
            "--mount-point",
            "/system",
            img.to_str().unwrap(),
            src.to_str().unwrap(),
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();

        assert_eq!(run(&args), 0);
        assert!(img.is_file() && std::fs::metadata(&img).unwrap().len() > 0);

        // Extract back with the existing erofs reader.
        let outdir = base.join("extracted");
        std::fs::create_dir_all(&outdir).unwrap();
        dna_core::erofs::extract::extract(&img, &outdir).unwrap();
        let root = outdir.join("out");
        let got = collect(&root);

        assert_eq!(got.get("hello.txt").map(|v| v.as_slice()), Some(b"hello erofs".as_slice()));
        assert_eq!(
            got.get("sub/nested.txt").map(|v| v.as_slice()),
            Some(b"nested content".as_slice())
        );
        assert_eq!(got.get("empty").map(|v| v.len()), Some(0));
        assert_eq!(got.get("big.bin").map(|v| v.as_slice()), Some(big.as_slice()));
        #[cfg(unix)]
        assert_eq!(got.get("link:hello.txt").is_none(), true);
        #[cfg(unix)]
        assert!(got.contains_key("link:link"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn mkerofs_applies_fs_config_to_root() {
        let base = temp_base("rootowner");
        let src = base.join("src");
        std::fs::create_dir_all(src.join("etc")).unwrap();
        std::fs::write(src.join("etc/x.txt"), b"x").unwrap();

        let cfg = base.join("fs_config");
        std::fs::write(
            &cfg,
            "/ 0 2000 0755\nvendor/ 0 2000 0755\nvendor/etc 0 2000 0755\n",
        )
        .unwrap();

        let img = base.join("out.img");
        let args: Vec<String> = [
            "mkerofs",
            "-T",
            "1700000000",
            "--fs-config-file",
            cfg.to_str().unwrap(),
            "--mount-point",
            "/vendor",
            img.to_str().unwrap(),
            src.to_str().unwrap(),
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();

        assert_eq!(run(&args), 0);
        let (uid, gid, mode) = dna_core::erofs::writer::tree::root_inode_owner(&img).unwrap();
        assert_eq!((uid, gid), (0, 2000));
        assert_eq!(mode & 0o170000, 0o040000);
        assert_eq!(mode & 0o7777, 0o755);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn mkerofs_cli_rejects_bad_args() {
        assert_eq!(run(&["mkerofs".to_string()]), 1);
        assert_eq!(
            run(&["mkerofs".to_string(), "--bogus".to_string(), "a".to_string(), "b".to_string()]),
            1
        );
        assert_eq!(
            run(&["mkerofs".to_string(), "-z".to_string(), "brotli".to_string(), "a".to_string(), "b".to_string()]),
            1
        );
    }
}
