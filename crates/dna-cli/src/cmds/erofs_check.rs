//! `dna erofs-check <img> [...]` — structural verification of EROFS images.
//!
//! Thin wrapper around `dna_core::erofs::reader::verify_image`: walks every
//! inode, validates nid bounds, xattr parsing (incl. security.selinux
//! consistency), symlink targets, sorted directory entries and decompresses
//! every compressed extent to `i_size`. Exit code is 0 only when every image
//! verifies cleanly; usage errors, open failures and any reported error give 1.

use std::path::Path;

use dna_core::erofs::reader::verify_image;

fn usage() {
    println!("Usage: dna erofs-check [options] <image.erofs> [image2 ...]");
    println!();
    println!("options:");
    println!("  -q, --quiet   only print images with errors");
    println!("  -h, --help    show this help");
}

pub fn run(args: &[String]) -> i32 {
    let mut images: Vec<String> = Vec::new();
    let mut quiet = false;
    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                usage();
                return 0;
            }
            "-q" | "--quiet" => quiet = true,
            a if a.starts_with('-') && a.len() > 1 => {
                eprintln!("erofs-check: unknown option '{a}'");
                usage();
                return 1;
            }
            a => images.push(a.to_string()),
        }
        i += 1;
    }
    if images.is_empty() {
        usage();
        return 1;
    }

    let mut failed = false;
    for img in &images {
        let path = Path::new(img);
        match verify_image(path) {
            Ok(rep) => {
                let ok = rep.ok();
                if !ok {
                    failed = true;
                }
                if !quiet || !ok {
                    println!(
                        "{img}: {} inodes, {} regular files ({} compressed, {} extents), {} dirs, {} symlinks, {} specials",
                        rep.inodes,
                        rep.regular_files,
                        rep.compressed_files,
                        rep.compressed_extents,
                        rep.dirs,
                        rep.symlinks,
                        rep.specials
                    );
                    println!(
                        "  image {} bytes, block size {}, blocks {}, xattrs {}, labeled inodes {}",
                        rep.image_len, rep.block_size, rep.blocks, rep.xattrs, rep.labeled
                    );
                    if ok {
                        println!("  ok");
                    } else {
                        println!("  {} error(s):", rep.errors.len());
                        for e in &rep.errors {
                            println!("    {e}");
                        }
                    }
                }
            }
            Err(e) => {
                failed = true;
                eprintln!("{img}: {e}");
            }
        }
    }
    if failed { 1 } else { 0 }
}
