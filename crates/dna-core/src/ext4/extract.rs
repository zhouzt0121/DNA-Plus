use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use super::reader::Ext4Reader;
use super::Inode;
use crate::fsmeta::{derive_img_basename, ConfigWriter, Style};
use crate::Result;

struct Walker {
    reader: Ext4Reader,
    out_root: PathBuf,
    cfg: ConfigWriter,
    hardlinks: HashMap<u32, PathBuf>,
}

fn mode0777(inode: &Inode) -> u32 {
    (inode.mode & 0o777) as u32
}

impl Walker {
    fn visit(&mut self, ino: u32, cfg_path: &str, out_path: &Path, is_root: bool) {
        let inode = match self.reader.read_inode(ino) {
            Ok(i) => i,
            Err(e) => {
                eprintln!("extract: could not read inode {}: {}", ino, e);
                return;
            }
        };
        let (label, caps) = self.reader.security(ino, &inode);
        if let Err(e) = self.cfg.record(
            cfg_path,
            inode.uid,
            inode.gid,
            mode0777(&inode),
            caps,
            label.as_deref(),
        ) {
            eprintln!("extract: {}: {}", out_path.display(), e);
        }

        let is_dir = inode.is_dir();
        if inode.links_count > 1 && !is_dir {
            if let Some(old) = self.hardlinks.get(&ino).cloned() {
                match fs::hard_link(&old, out_path) {
                    Ok(()) => return,
                    Err(e) => {
                        eprintln!(
                            "extract: while creating hard link {}: {}",
                            out_path.display(),
                            e
                        );
                        // fall back to copy below
                        if inode.is_symlink() {
                            self.do_symlink(ino, &inode, out_path);
                        } else if inode.is_reg() {
                            self.do_file(ino, &inode, out_path);
                        }
                        return;
                    }
                }
            } else {
                self.hardlinks.insert(ino, out_path.to_path_buf());
            }
        }

        if inode.is_symlink() {
            self.do_symlink(ino, &inode, out_path);
        } else if inode.is_reg() {
            self.do_file(ino, &inode, out_path);
        } else if is_dir {
            if !is_root {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    let mut b = fs::DirBuilder::new();
                    b.mode(0o700);
                    if let Err(e) = b.create(out_path) {
                        if e.kind() != std::io::ErrorKind::AlreadyExists {
                            eprintln!(
                                "extract: while making directory {}: {}",
                                out_path.display(),
                                e
                            );
                        }
                    }
                }
                #[cfg(not(unix))]
                {
                    if let Err(e) = fs::create_dir(out_path) {
                        if e.kind() != std::io::ErrorKind::AlreadyExists {
                            eprintln!(
                                "extract: while making directory {}: {}",
                                out_path.display(),
                                e
                            );
                        }
                    }
                }
            }
            let entries = match self.reader.read_dir_ino(ino, &inode) {
                Ok(e) => e,
                Err(e) => {
                    eprintln!("extract: while reading directory {}: {}", out_path.display(), e);
                    return;
                }
            };
            for ent in entries {
                if ent.name == "." || ent.name == ".." {
                    continue;
                }
                if ent.name_bytes.iter().any(|&c| c == b'/' || c == 0) || ent.name.contains('/') {
                    eprintln!("extract: skipping unsafe name {:?}", ent.name);
                    continue;
                }
                if ent.inode == 0 {
                    continue;
                }
                let child_cfg = format!("{}/{}", cfg_path, ent.name);
                let child_out = out_path.join(&ent.name);
                self.visit(ent.inode, &child_cfg, &child_out, false);
            }
        }
        // device nodes, fifos, sockets: metadata only
    }

    fn do_file(&mut self, ino: u32, inode: &Inode, out_path: &Path) {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o700);
        }
        let mut f = match opts.open(out_path) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("extract: while opening {}: {}", out_path.display(), e);
                return;
            }
        };
        if let Err(e) = self.reader.read_file_to_ino(ino, inode, &mut f) {
            eprintln!("extract: while reading ext2 file {}: {}", out_path.display(), e);
        }
    }

    fn do_symlink(&mut self, ino: u32, inode: &Inode, out_path: &Path) {
        let target_bytes = match self.reader.read_symlink_bytes(ino, inode) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("extract: while reading symlink {}: {}", out_path.display(), e);
                return;
            }
        };
        // Never pass NUL padding (e.g. from i_block) to symlink(2).
        let target_len = target_bytes
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(target_bytes.len());
        let target = String::from_utf8_lossy(&target_bytes[..target_len]).into_owned();
        #[cfg(unix)]
        {
            if let Err(e) = std::os::unix::fs::symlink(&target, out_path) {
                eprintln!(
                    "extract: while creating symlink {} -> {}: {}",
                    out_path.display(),
                    target,
                    e
                );
            }
        }
        #[cfg(not(unix))]
        {
            eprintln!(
                "extract: warning: creating symlink placeholder file {} -> {}",
                out_path.display(),
                target
            );
            if let Err(e) = fs::write(out_path, target.as_bytes()) {
                eprintln!("extract: while writing {}: {}", out_path.display(), e);
            }
        }
    }
}

pub fn extract(image: &Path, outdir: &Path) -> Result<()> {
    let image_str = image.to_string_lossy().into_owned();
    let basename = derive_img_basename(&image_str);
    let out_root = outdir.join(&basename);
    let config_dir = outdir.join("config");
    fs::create_dir_all(outdir)?;
    fs::create_dir_all(&out_root)?;
    fs::create_dir_all(&config_dir)?;

    let mut cfg = ConfigWriter::create(&config_dir, &basename, "", Style::Ext)?;
    let reader = match Ext4Reader::open(image) {
        Ok(r) => r,
        Err(e) => {
            let _ = cfg.finish();
            return Err(e);
        }
    };
    let mut walker = Walker {
        reader,
        out_root: out_root.clone(),
        cfg,
        hardlinks: HashMap::new(),
    };
    walker.visit(2, "", &out_root, true);
    walker.cfg.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ext4::{
        compat, incompat, ro_compat, DirEntry as RawDirEntry, Extent, ExtentHeader, GroupDesc,
        Inode, Superblock,
    };
    use std::io::Write as _;

    const BS: usize = 4096;
    const TOTAL_BLOCKS: usize = 32;

    fn put(b: &mut [u8], off: usize, data: &[u8]) {
        b[off..off + data.len()].copy_from_slice(data);
    }
    fn w32(b: &mut [u8], off: usize, v: u32) {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn w16(b: &mut [u8], off: usize, v: u16) {
        b[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }

    fn dir_block(entries: &[(u32, &str, u8)]) -> Vec<u8> {
        let mut b = vec![0u8; BS];
        let mut off = 0usize;
        for (i, (ino, name, ft)) in entries.iter().enumerate() {
            let rec = if i + 1 == entries.len() {
                BS - off
            } else {
                (8 + name.len() + 3) & !3
            };
            let e = RawDirEntry {
                inode: *ino,
                rec_len: rec as u16,
                name_len: name.len() as u16,
                file_type: *ft,
                name: name.as_bytes().to_vec(),
            };
            put(&mut b, off, &e.to_bytes(true));
            off += rec;
        }
        b
    }
    fn extent_iblock(exts: &[(u32, u16, u64)]) -> [u8; 60] {
        let mut b = [0u8; 60];
        let h = ExtentHeader {
            magic: 0xF30A,
            entries: exts.len() as u16,
            max: 3,
            depth: 0,
            generation: 0,
        };
        b[..12].copy_from_slice(&h.to_bytes());
        for (i, (blk, len, start)) in exts.iter().enumerate() {
            let e = Extent {
                ee_block: *blk,
                ee_len: *len,
                ee_start_hi: (*start >> 32) as u16,
                ee_start_lo: *start as u32,
            };
            b[12 + i * 12..24 + i * 12].copy_from_slice(&e.to_bytes());
        }
        b
    }
    fn direct_iblock(blocks: &[u32]) -> [u8; 60] {
        let mut b = [0u8; 60];
        for (i, blk) in blocks.iter().enumerate() {
            w32(&mut b, i * 4, *blk);
        }
        b
    }
    fn mk_inode(
        mode: u16,
        uid: u32,
        gid: u32,
        size: u64,
        links: u16,
        flags: u32,
        blocks: u64,
        i_block: [u8; 60],
        file_acl: u64,
    ) -> Inode {
        Inode {
            mode,
            uid,
            gid,
            size,
            links_count: links,
            flags,
            blocks,
            i_block,
            file_acl,
            extra_isize: 32,
            ..Default::default()
        }
    }
    fn write_xattr_in_inode(raw: &mut [u8], index: u8, name: &str, value: &[u8]) {
        // Real ibody layout (not a 32-byte block header): 4-byte magic-only
        // header at 128+extra_isize=160, first entry at 164, and
        // e_value_offs relative to the first entry.
        w32(raw, 160, 0xEA020000);
        let entry_off = 164usize;
        let voffs = ((16 + name.len() + 3) & !3) as u16;
        raw[entry_off] = name.len() as u8;
        raw[entry_off + 1] = index;
        w16(raw, entry_off + 2, voffs);
        w32(raw, entry_off + 4, 0);
        w32(raw, entry_off + 8, value.len() as u32);
        w32(raw, entry_off + 12, 0);
        put(raw, entry_off + 16, name.as_bytes());
        put(raw, entry_off + voffs as usize, value);
    }
    fn ea_block_cap() -> Vec<u8> {
        let mut b = vec![0u8; BS];
        w32(&mut b, 0, 0xEA020000);
        w32(&mut b, 4, 1);
        w32(&mut b, 8, 1);
        let name = "capability";
        b[32] = name.len() as u8;
        b[33] = 6;
        w16(&mut b, 34, 64);
        w32(&mut b, 36, 0);
        w32(&mut b, 40, 20);
        put(&mut b, 48, name.as_bytes());
        // capability v2: magic|eff, permitted[0]=1, rest 0
        w32(&mut b, 64, 0x02000001);
        w32(&mut b, 68, 1);
        b
    }

    fn build_image() -> Vec<u8> {
        let mut img = vec![0u8; TOTAL_BLOCKS * BS];
        // superblock
        let sb = Superblock {
            inodes_count: 32,
            blocks_count_lo: TOTAL_BLOCKS as u32,
            first_data_block: 0,
            log_block_size: 2,
            blocks_per_group: 32768,
            clusters_per_group: 32768,
            inodes_per_group: 32,
            magic: 0xEF53,
            rev_level: 1,
            first_ino: 11,
            inode_size: 256,
            feature_compat: compat::EXT_ATTR,
            feature_incompat: incompat::FILETYPE | incompat::EXTENTS | incompat::INLINE_DATA,
            feature_ro_compat: ro_compat::EXTRA_ISIZE,
            desc_size: 32,
            ..Default::default()
        };
        put(&mut img, 1024, &sb.to_bytes());
        // group desc at block 1
        let gd = GroupDesc {
            block_bitmap: 2,
            inode_bitmap: 3,
            inode_table: 4,
            free_blocks_count: 20,
            free_inodes_count: 20,
            used_dirs_count: 2,
            ..Default::default()
        };
        put(&mut img, BS, &gd.to_bytes(32));

        // blocks
        let root_entries = [
            (2u32, ".", 2u8),
            (2, "..", 2),
            (3, "hello.txt", 1),
            (4, "fastlink", 7),
            (5, "slowlink", 7),
            (6, "subdir", 2),
            (8, "inline.txt", 1),
            (9, "hard1", 1),
            (9, "hard2", 1),
            (10, "cap.txt", 1),
            (11, "inlinelink", 7),
        ];
        put(&mut img, 6 * BS, &dir_block(&root_entries));
        put(&mut img, 7 * BS, &vec![b'A'; BS]);
        put(&mut img, 8 * BS, &vec![b'C'; 100]);
        put(&mut img, 9 * BS, &vec![b'x'; 100]);
        let sub_entries = [(6u32, ".", 2u8), (2, "..", 2), (7, "inner.txt", 1)];
        put(&mut img, 10 * BS, &dir_block(&sub_entries));
        put(&mut img, 11 * BS, b"inner");
        put(&mut img, 12 * BS, &ea_block_cap());
        put(&mut img, 13 * BS, b"harddata");
        put(&mut img, 14 * BS, b"cap!");

        // inodes (table at block 4, 256 bytes each)
        let write_ino = |img: &mut Vec<u8>, ino: u32, inode: &Inode, xattr: Option<(u8, &str, Vec<u8>)>| {
            let off = 4 * BS + ((ino - 1) as usize) * 256;
            let mut raw = inode.to_bytes(256);
            if let Some((idx, name, val)) = xattr {
                write_xattr_in_inode(&mut raw, idx, name, &val);
            }
            put(img, off, &raw);
        };

        // 2 root
        write_ino(
            &mut img,
            2,
            &mk_inode(0o040755, 0, 0, BS as u64, 2, 0, 8, direct_iblock(&[6]), 0),
            None,
        );
        // 3 hello extents with hole, selinux in-inode
        let mut selinux = b"u:object_r:system_file:s0".to_vec();
        selinux.push(0);
        write_ino(
            &mut img,
            3,
            &mk_inode(
                0o100644,
                1000,
                1001,
                (BS * 2 + 100) as u64,
                1,
                super::super::EXT4_EXTENTS_FL,
                16,
                extent_iblock(&[(0, 1, 7), (2, 1, 8)]),
                0,
            ),
            Some((6, "selinux", selinux)),
        );
        // 4 fast symlink
        let mut ib = [0u8; 60];
        put(&mut ib, 0, b"hello.txt");
        write_ino(
            &mut img,
            4,
            &mk_inode(0o120777, 0, 0, 9, 1, 0, 0, ib, 0),
            None,
        );
        // 5 slow symlink 100 x extents block 9
        write_ino(
            &mut img,
            5,
            &mk_inode(
                0o120777,
                0,
                0,
                100,
                1,
                super::super::EXT4_EXTENTS_FL,
                8,
                extent_iblock(&[(0, 1, 9)]),
                0,
            ),
            None,
        );
        // 6 subdir legacy
        write_ino(
            &mut img,
            6,
            &mk_inode(0o040755, 1002, 1003, BS as u64, 2, 0, 8, direct_iblock(&[10]), 0),
            None,
        );
        // 7 inner legacy direct
        write_ino(
            &mut img,
            7,
            &mk_inode(0o100600, 0, 0, 5, 1, 0, 8, direct_iblock(&[11]), 0),
            None,
        );
        // 8 inline data 80 bytes
        let inline_data: Vec<u8> = (0..80u8).collect();
        let mut ib2 = [0u8; 60];
        ib2.copy_from_slice(&inline_data[..60]);
        write_ino(
            &mut img,
            8,
            &mk_inode(
                0o100644,
                0,
                0,
                80,
                1,
                super::super::EXT4_INLINE_DATA_FL,
                0,
                ib2,
                0,
            ),
            Some((7, "data", inline_data[60..].to_vec())),
        );
        // 9 hardlink file
        write_ino(
            &mut img,
            9,
            &mk_inode(
                0o100644,
                0,
                0,
                8,
                2,
                super::super::EXT4_EXTENTS_FL,
                8,
                extent_iblock(&[(0, 1, 13)]),
                0,
            ),
            None,
        );
        // 11 inline symlink: 82-byte target, first 60 in i_block, rest in system.data
        let inline_target: Vec<u8> = {
            let mut t = Vec::new();
            while t.len() < 82 {
                t.extend_from_slice(b"dir1/sub/");
            }
            t.truncate(82);
            t
        };
        let mut ib3 = [0u8; 60];
        ib3.copy_from_slice(&inline_target[..60]);
        write_ino(
            &mut img,
            11,
            &mk_inode(
                0o120777,
                1000,
                1000,
                82,
                1,
                super::super::EXT4_INLINE_DATA_FL,
                0,
                ib3,
                0,
            ),
            Some((7, "data", inline_target[60..].to_vec())),
        );
        // 10 cap file with EA block 12
        write_ino(
            &mut img,
            10,
            &mk_inode(
                0o100755,
                0,
                0,
                4,
                1,
                super::super::EXT4_EXTENTS_FL,
                16,
                extent_iblock(&[(0, 1, 14)]),
                12,
            ),
            None,
        );
        img
    }

    #[test]
    fn reader_checks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.img");
        fs::write(&path, build_image()).unwrap();
        let r = Ext4Reader::open(&path).unwrap();
        assert_eq!(r.block_size(), 4096);
        let hello = r.read_inode(3).unwrap();
        assert_eq!(hello.size, (BS * 2 + 100) as u64);
        let data = r.read_all_ino(3, &hello).unwrap();
        assert_eq!(data.len(), BS * 2 + 100);
        assert!(data[..BS].iter().all(|&b| b == b'A'));
        assert!(data[BS..BS * 2].iter().all(|&b| b == 0));
        assert!(data[BS * 2..].iter().all(|&b| b == b'C'));
        let (label, _) = r.security(3, &hello);
        assert_eq!(label.as_deref(), Some("u:object_r:system_file:s0"));

        let fast = r.read_inode(4).unwrap();
        assert_eq!(r.read_symlink(4, &fast).unwrap(), "hello.txt");
        let slow = r.read_inode(5).unwrap();
        assert_eq!(r.read_symlink(5, &slow).unwrap().len(), 100);

        let inline = r.read_inode(8).unwrap();
        let idata = r.read_all_ino(8, &inline).unwrap();
        assert_eq!(idata, (0..80u8).collect::<Vec<_>>());

        let ilink = r.read_inode(11).unwrap();
        let itarget = r.read_symlink_bytes(11, &ilink).unwrap();
        assert_eq!(itarget.len(), 82);
        assert!(!itarget.contains(&0), "inline symlink contains NUL: {:?}", itarget);
        assert!(itarget.starts_with(b"dir1/sub/"));

        let capino = r.read_inode(10).unwrap();
        let (_, caps) = r.security(10, &capino);
        assert_eq!(caps, 1);

        let root = r.read_inode(2).unwrap();
        let ents = r.read_dir_ino(2, &root).unwrap();
        assert!(ents.iter().any(|e| e.name == "hello.txt" && e.inode == 3));
        assert!(ents.iter().filter(|e| e.inode == 9).count() == 2);

        let sub = r.read_inode(6).unwrap();
        let sents = r.read_dir_ino(6, &sub).unwrap();
        assert!(sents.iter().any(|e| e.name == "inner.txt"));
        let inner = r.read_inode(7).unwrap();
        assert_eq!(r.read_all_ino(7, &inner).unwrap(), b"inner");
    }

    #[test]
    fn extract_test() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("test.img");
        fs::write(&image, build_image()).unwrap();
        let out = dir.path().join("out");
        extract(&image, &out).unwrap();

        // find extracted root (not "config")
        let mut root: Option<PathBuf> = None;
        for e in fs::read_dir(&out).unwrap() {
            let e = e.unwrap();
            if e.file_name() != "config" {
                root = Some(e.path());
            }
        }
        let root = root.expect("extracted root");
        let hello = fs::read(root.join("hello.txt")).unwrap();
        assert_eq!(hello.len(), BS * 2 + 100);
        assert!(hello[..BS].iter().all(|&b| b == b'A'));
        assert!(hello[BS..BS * 2].iter().all(|&b| b == 0));
        assert_eq!(fs::read(root.join("subdir/inner.txt")).unwrap(), b"inner");
        assert_eq!(
            fs::read(root.join("inline.txt")).unwrap(),
            (0..80u8).collect::<Vec<_>>()
        );
        assert_eq!(fs::read(root.join("hard1")).unwrap(), b"harddata");
        assert_eq!(fs::read(root.join("hard2")).unwrap(), b"harddata");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let i1 = fs::metadata(root.join("hard1")).unwrap().ino();
            let i2 = fs::metadata(root.join("hard2")).unwrap().ino();
            assert_eq!(i1, i2);
            assert_eq!(
                fs::read_link(root.join("fastlink")).unwrap(),
                Path::new("hello.txt")
            );
            assert_eq!(fs::read_link(root.join("slowlink")).unwrap().to_string_lossy().len(), 100);
            let il = fs::read_link(root.join("inlinelink")).unwrap();
            assert_eq!(il.to_string_lossy().len(), 82);
            assert!(!il.to_string_lossy().contains('\0'));
        }

        // config files: locate by suffix
        let cfgdir = out.join("config");
        let mut fsconfig = String::new();
        let mut contexts = String::new();
        for e in fs::read_dir(&cfgdir).unwrap() {
            let e = e.unwrap();
            let name = e.file_name().to_string_lossy().into_owned();
            let content = fs::read_to_string(e.path()).unwrap_or_default();
            if name.ends_with("_fs_config") {
                fsconfig = content;
            } else if name.ends_with("_file_contexts") {
                contexts = content;
            }
        }
        assert!(fsconfig.contains("hello.txt"), "fs_config: {}", fsconfig);
        assert!(fsconfig.contains("1000"), "fs_config: {}", fsconfig);
        assert!(fsconfig.contains("cap.txt"), "fs_config: {}", fsconfig);
        assert!(
            fsconfig.contains("capabilities="),
            "capabilities missing in fs_config: {}",
            fsconfig
        );
        assert!(
            contexts.contains("u:object_r:system_file:s0"),
            "contexts: {}",
            contexts
        );
        assert!(contexts.contains(r"hello\.txt"), "contexts: {}", contexts);
    }
}
