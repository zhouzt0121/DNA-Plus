//! Port of DNA's extract_f2fs.c.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

use crate::f2fs::reader::F2fsReader;
use crate::f2fs::{F2FS_NODUMP_FL, NULL_ADDR};
use crate::fsmeta::{derive_img_basename, Style};
use crate::{DnaError, Result};

fn mode_of(inode_mode: u16) -> u32 { (inode_mode & 0o7777) as u32 }

fn set_perm(path: &Path, mode: u32) {
    #[cfg(unix)]
    { let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode)); }
    #[cfg(not(unix))]
    { let _ = path; }
}

struct Walker<'a> {
    reader: &'a F2fsReader,
    visited_dirs: HashSet<u32>,
    cur_path: String,
    errors: usize,
}

impl<'a> Walker<'a> {
    fn record(&self, writer: &mut crate::fsmeta::ConfigWriter, inode: &crate::f2fs::reader::Inode, full_path: &str) -> Result<()> {
        let (label, caps) = self.reader.security(inode);
        writer.record(full_path, inode.raw.i_uid, inode.raw.i_gid, (inode.mode() & 0o777) as u32, caps, label.as_deref())
    }

    fn walk(&mut self, writer: &mut crate::fsmeta::ConfigWriter, ino: u32, name: Option<&str>, out_path: &Path, is_root: bool) -> Result<()> {
        let inode = self.reader.read_inode(ino)?;
        let mode = inode.mode();
        if inode.raw.i_flags & F2FS_NODUMP_FL != 0 {
            eprintln!("f2fs_extract: nodump file skipped: {}", ino);
            return Ok(());
        }
        if inode.is_encrypted() {
            eprintln!("f2fs_extract: encrypted file skipped: {}", ino);
            return Ok(());
        }
        let is_dir = (mode & 0o170000) == 0o040000;
        let is_reg = (mode & 0o170000) == 0o100000;
        let is_lnk = (mode & 0o170000) == 0o120000;
        let is_dev = (mode & 0o170000) == 0o020000 || (mode & 0o170000) == 0o060000
            || (mode & 0o170000) == 0o010000 || (mode & 0o170000) == 0o140000;
        if !is_dir && !is_reg && !is_lnk && !is_dev {
            eprintln!("f2fs_extract: not a valid file type for inode {}", ino);
            return Ok(());
        }
        if inode.raw.i_links != 1 && !is_dir {
            eprintln!("f2fs_extract: hard link detected for inode {} (duplicated)", ino);
        }

        let full_path = if is_root { "/".to_string() } else if self.cur_path.is_empty() {
            format!("/{}", name.unwrap_or(""))
        } else { format!("{}/{}", self.cur_path, name.unwrap_or("")) };

        // Record before descending (matches C record_inode placement).
        self.record(writer, &inode, &full_path)?;

        if is_dev {
            // Metadata only: recorded above, no node created.
            return Ok(());
        }

        if is_dir {
            if !self.visited_dirs.insert(ino) { return Ok(()); }
            if !is_root {
                #[cfg(unix)]
                {
                    let mut b = fs::DirBuilder::new();
                    b.mode(mode_of(mode));
                    let _ = b.create(out_path);
                }
                #[cfg(not(unix))]
                { let _ = fs::create_dir(out_path); }
            } else {
                let _ = fs::create_dir_all(out_path);
            }
            let saved = self.cur_path.clone();
            if !is_root {
                self.cur_path = full_path.clone();
            }
            let entries = self.reader.read_dir(&inode)?;
            for ent in entries {
                let entry_name = String::from_utf8_lossy(&ent.name).into_owned();
                if entry_name.contains('/') || entry_name.contains('\0') { continue; }
                let child_out = out_path.join(&entry_name);
                if let Err(e) = self.walk(writer, ent.ino, Some(&entry_name), &child_out, false) {
                    self.errors += 1;
                    let child_path = if self.cur_path.is_empty() { format!("/{}", entry_name) } else { format!("{}/{}", self.cur_path, entry_name) };
                    eprintln!("f2fs_extract: {}: {}", child_path, e);
                }
            }
            self.cur_path = saved;
            if !is_root { set_perm(out_path, mode_of(mode)); }
            return Ok(());
        }

        if is_lnk {
            let target_bytes = self.reader.read_file_vec(&inode)?;
            let target = String::from_utf8_lossy(&target_bytes).into_owned();
            #[cfg(unix)]
            {
                let _ = fs::remove_file(out_path);
                match std::os::unix::fs::symlink(&target, out_path) {
                    Ok(()) => {}
                    Err(e) => eprintln!("f2fs_extract: symlink {}: {}", full_path, e),
                }
            }
            #[cfg(not(unix))]
            {
                let mut f = OpenOptions::new().create(true).write(true).truncate(true).open(out_path)?;
                f.write_all(target_bytes.as_slice())?;
            }
            return Ok(());
        }

        // Regular file.
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        { opts.mode(mode_of(mode)); }
        let mut f = opts.open(out_path)?;
        self.reader.read_file_to(&inode, &mut f)?;
        drop(f);
        set_perm(out_path, mode_of(mode));
        Ok(())
    }
}

pub fn extract(image: &Path, outdir: &Path) -> Result<()> {
    let reader = F2fsReader::open(image)?;
    let basename = derive_img_basename(&image.to_string_lossy());
    let out_full = outdir.join(&basename);
    fs::create_dir_all(&out_full)?;
    let config_dir = outdir.join("config");
    fs::create_dir_all(&config_dir)?;
    // Scope the writer so it is finished AND dropped before we write
    // f2fs_info: fsmeta creates an empty f2fs_info placeholder and a
    // later drop/finish would truncate our size back to 0.
    let errors = {
        let mut writer = crate::fsmeta::ConfigWriter::create(&config_dir, &basename, "system", Style::F2fs)?;
        let mut walker = Walker { reader: &reader, visited_dirs: HashSet::new(), cur_path: String::new(), errors: 0 };
        let root = reader.root_ino();
        let mut nerr = 0usize;
        if let Err(e) = walker.walk(&mut writer, root, None, &out_full, true) {
            eprintln!("f2fs_extract: /: {}", e);
            nerr += 1;
        }
        nerr += walker.errors;
        writer.finish()?;
        nerr
    };
    let _ = NULL_ADDR;
    // fsmeta writes an empty f2fs_info placeholder; fill it with the
    // filesystem size (block_count * block_size), like ext4_info.
    let info_size = {
        // Must be the image size (e.g. 134217728), never the 0 left by
        // the fsmeta placeholder. Take the larger of the superblock
        // size and the actual file length so a zero/truncated
        // block_count cannot produce an empty f2fs_info; written here
        // (after the ConfigWriter above is finished and dropped).
        let sb_size = reader.sb.block_count.checked_mul(reader.sb.block_size() as u64).unwrap_or(0);
        let file_size = fs::metadata(image).map(|m| m.len()).unwrap_or(0);
        sb_size.max(file_size)
    };
    let info = format!("{}\n", info_size);
    fs::write(config_dir.join(format!("{}_f2fs_info", basename)), &info)?;
    fs::write(config_dir.join("f2fs_info"), &info)?;
    if errors > 0 {
        return Err(DnaError::other(format!("f2fs_extract: {} error(s) during extraction (see above)", errors)));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::f2fs::layout::*;
    use crate::f2fs::*;
    use std::io::Write as _;

    const SEG0: u32 = 2048;
    const CP: u32 = 512;
    const MAIN: u32 = 4096;

    fn blk(img: &mut Vec<u8>, n: u32) -> &mut [u8] {
        let o = n as usize * 4096;
        if img.len() < o + 4096 { img.resize(o + 4096, 0); }
        &mut img[o..o + 4096]
    }
    fn superblock(b: &mut [u8]) {
        put_u32(b, 0, F2FS_SUPER_MAGIC);
        put_u16(b, 4, 1); put_u16(b, 6, 0);
        put_u32(b, 8, 9); put_u32(b, 12, 3); put_u32(b, 16, 12); put_u32(b, 20, 9);
        put_u32(b, 24, 1); put_u32(b, 28, 1); put_u32(b, 32, 4092);
        put_u64(b, 36, 8192);
        put_u32(b, 44, 16); put_u32(b, 48, 16);
        put_u32(b, 52, 1); put_u32(b, 56, 1); put_u32(b, 60, 1); put_u32(b, 64, 1); put_u32(b, 68, 8);
        put_u32(b, 72, SEG0); put_u32(b, 76, CP); put_u32(b, 80, SEG0 + 512); put_u32(b, 84, SEG0 + 1024);
        put_u32(b, 88, SEG0 + 1536); put_u32(b, 92, MAIN);
        put_u32(b, 96, 4); put_u32(b, 100, 3); put_u32(b, 104, 1);
        put_u32(b, 1216, 0); put_u16(b, 1220, 1);
    }
    fn checkpoint(b: &mut [u8]) {
        // Real f2fs_checkpoint offsets (see Checkpoint::parse in mod.rs).
        put_u64(b, 0, 7);
        put_u64(b, 8, 8000);
        put_u32(b, 84, 0); // cur_data_segno[0]
        put_u32(b, 132, 0); // flags: no compact
        put_u32(b, 136, 3); // cp_pack_total
        put_u32(b, 140, 1); // cp_pack_start_sum
        put_u32(b, 144, 2); // cp_pack_end_sum
        put_u32(b, 148, 9); put_u32(b, 152, 6); // valid_node/inode
        put_u32(b, 156, 10); // next_free_nid
        put_u32(b, 160, 16); put_u32(b, 164, 16); // sit/nat bitmap sizes
        put_u32(b, 168, 4092); // checksum_offset
    }
    fn inode_block(ino: u32, mode: u16, inline: u8, size: u64) -> Vec<u8> {
        let mut b = vec![0u8; 4096];
        put_u16(&mut b, 0, mode); b[3] = inline;
        put_u32(&mut b, 4, 1000); put_u32(&mut b, 8, 1001); put_u32(&mut b, 12, 1);
        put_u64(&mut b, 16, size); put_u64(&mut b, 24, 1);
        // i_pino@84 in the real layout (i_generation@68, i_current_depth@72,
        // i_xattr_nid@76, i_flags@80, i_pino@84); the old test wrote it at
        // 80, i.e. into i_flags.
        put_u32(&mut b, 84, if ino == 4 { 0 } else { 4 });
        put_u32(&mut b, NODE_FOOTER_OFF, ino); put_u32(&mut b, NODE_FOOTER_OFF + 4, ino);
        b
    }
    fn set_addr(b: &mut [u8], idx: usize, v: u32) { put_u32(b, INODE_I_ADDR_OFF + idx * 4, v); }
    fn add_inline_xattr_selinux(b: &mut [u8], label: &str) {
        let words = DEFAULT_INLINE_XATTR_ADDRS;
        let start = INODE_I_ADDR_OFF + (ADDRS_PER_INODE_RAW - words) * 4;
        put_u32(b, start, F2FS_XATTR_MAGIC);
        put_u32(b, start + 4, 1);
        let mut o = start + XATTR_HEADER_SIZE;
        b[o] = 6; b[o + 1] = 7; put_u16(b, o + 2, label.len() as u16);
        b[o + 4..o + 11].copy_from_slice(b"selinux");
        b[o + 11..o + 11 + label.len()].copy_from_slice(label.as_bytes());
    }
    fn dentry_block(entries: &[(u32, &str, u8)]) -> Vec<u8> {
        let mut b = vec![0u8; 4096];
        let fn_off = 30 + NR_DENTRY_IN_BLOCK * DENTRY_SIZE;
        for (i, (ino, name, ft)) in entries.iter().enumerate() {
            b[i / 8] |= 1 << (i % 8);
            let o = 30 + i * DENTRY_SIZE;
            put_u32(&mut b, o, 0); put_u32(&mut b, o + 4, *ino); put_u16(&mut b, o + 8, name.len() as u16); b[o + 10] = *ft;
            b[fn_off + i * 8..fn_off + i * 8 + name.len()].copy_from_slice(name.as_bytes());
        }
        b
    }
    fn build_image(path: &Path) {
        let mut img = Vec::new();
        // superblocks (block0 and backup block1, sb at +1024)
        for sbblk in [0u32, 1u32] {
            let mut tmp = vec![0u8; 2048];
            superblock(&mut tmp);
            let o = sbblk as usize * 4096 + 1024;
            if img.len() < o + 2048 { img.resize(o + 2048, 0); }
            img[o..o + 2048].copy_from_slice(&tmp);
        }
        // checkpoint head / summary / tail
        let mut head = vec![0u8; 4096]; checkpoint(&mut head);
        blk(&mut img, CP).copy_from_slice(&head);
        // NAT journal in hot-data summary (block CP+1)
        let journal: Vec<(u32, u32, u32)> = vec![
            (4, 4, MAIN + 100), (5, 5, MAIN + 110), (6, 6, MAIN + 120),
            (7, 7, MAIN + 130), (8, 8, MAIN + 140), (9, 9, MAIN + 150),
        ];
        {
            let s = blk(&mut img, CP + 1).to_vec();
            let mut s = s;
            put_u16(&mut s, SUMMARY_JOURNAL_OFFSET, journal.len() as u16);
            put_u16(&mut s, SUMMARY_JOURNAL_OFFSET + 2, 0);
            for (i, (nid, ino, ba)) in journal.iter().enumerate() {
                let o = SUMMARY_JOURNAL_OFFSET + 4 + i * JOURNAL_ENTRY_SIZE;
                put_u32(&mut s, o, *nid);
                NatEntry { version: 0, ino: *ino, block_addr: *ba }.write_to(&mut s, o + 4);
            }
            blk(&mut img, CP + 1).copy_from_slice(&s);
        }
        blk(&mut img, CP + 2).copy_from_slice(&head);

        // root inode 4: inline dentry
        {
            let mut b = inode_block(4, 0o40755, F2FS_INLINE_DENTRY, 0);
            let raw = F2fsInode::parse(&b);
            let (_slots, _bl, dent_off, fn_off) = crate::f2fs::reader::inline_dentry_params(&raw);
            let start = INODE_I_ADDR_OFF + 4;
            let entries: [(u32, &str, u8); 4] = [(5, "hello.txt", 1), (6, "big.bin", 1), (7, "link", 7), (8, "sub", 4)];
            // Real F2FS slot allocation: a name occupies ceil(len/8)
            // consecutive 8-byte filename slots, the dentry/bitmap live
            // at the first of those slots, and the next entry starts
            // after all of them. Placing entries at consecutive slots
            // made "hello.txt" (9 bytes) overlap slot 1, so writing
            // "big.bin" there overwrote its last byte ('t' -> 'b').
            let mut slot = 0usize;
            for (ino, name, ft) in entries.iter() {
                b[start + slot / 8] |= 1 << (slot % 8);
                let o = start + dent_off + slot * DENTRY_SIZE;
                put_u32(&mut b, o + 4, *ino); put_u16(&mut b, o + 8, name.len() as u16); b[o + 10] = *ft;
                let fo = start + fn_off + slot * F2FS_SLOT_LEN;
                b[fo..fo + name.len()].copy_from_slice(name.as_bytes());
                slot += (name.len() + F2FS_SLOT_LEN - 1) / F2FS_SLOT_LEN;
            }
            blk(&mut img, MAIN + 100).copy_from_slice(&b);
        }
        // file 5: inline data + inline selinux xattr
        {
            let mut b = inode_block(5, 0o100644, F2FS_INLINE_DATA | F2FS_INLINE_XATTR, 11);
            let data = b"hello f2fs\n";
            let start = INODE_I_ADDR_OFF + 4;
            b[start..start + data.len()].copy_from_slice(data);
            add_inline_xattr_selinux(&mut b, "u:object_r:system_file:s0");
            blk(&mut img, MAIN + 110).copy_from_slice(&b);
        }
        // file 6: two direct blocks
        {
            let mut b = inode_block(6, 0o100600, 0, 5000);
            set_addr(&mut b, 0, MAIN + 101); set_addr(&mut b, 1, MAIN + 102);
            blk(&mut img, MAIN + 120).copy_from_slice(&b);
            let mut d1 = vec![b'A'; 4096]; blk(&mut img, MAIN + 101).copy_from_slice(&d1);
            let mut d2 = vec![b'B'; 4096]; blk(&mut img, MAIN + 102).copy_from_slice(&d2);
            let _ = &mut d1; let _ = &mut d2;
        }
        // symlink 7: inline data
        {
            let mut b = inode_block(7, 0o120777, F2FS_INLINE_DATA, 9);
            let start = INODE_I_ADDR_OFF + 4;
            b[start..start + 9].copy_from_slice(b"hello.txt");
            blk(&mut img, MAIN + 130).copy_from_slice(&b);
        }
        // subdir 8: normal dentry block
        {
            let mut b = inode_block(8, 0o40750, 0, 4096);
            set_addr(&mut b, 0, MAIN + 103);
            blk(&mut img, MAIN + 140).copy_from_slice(&b);
            let db = dentry_block(&[(9, "inner.txt", 1)]);
            blk(&mut img, MAIN + 103).copy_from_slice(&db);
        }
        // inner file 9
        {
            let mut b = inode_block(9, 0o100644, 0, 5);
            set_addr(&mut b, 0, MAIN + 104);
            blk(&mut img, MAIN + 150).copy_from_slice(&b);
            let mut d = vec![0u8; 4096]; d[..5].copy_from_slice(b"inner");
            blk(&mut img, MAIN + 104).copy_from_slice(&d);
        }
        let mut f = std::fs::File::create(path).unwrap();
        f.write_all(&img).unwrap();
    }

    #[test]
    fn reader_and_extract() {
        let dir = tempfile::tempdir().unwrap();
        let img_path = dir.path().join("test.img");
        build_image(&img_path);
        // reader checks
        let r = F2fsReader::open(&img_path).unwrap();
        assert_eq!(r.root_ino(), 4);
        let root = r.read_inode(4).unwrap();
        let entries = r.read_dir(&root).unwrap();
        let names: Vec<String> = entries.iter().map(|e| String::from_utf8_lossy(&e.name).into_owned()).collect();
        assert_eq!(names, vec!["hello.txt", "big.bin", "link", "sub"]);
        let hello = r.read_inode(5).unwrap();
        assert_eq!(r.read_file_vec(&hello).unwrap(), b"hello f2fs\n");
        let (label, _caps) = r.security(&hello);
        assert_eq!(label.as_deref(), Some("u:object_r:system_file:s0"));
        let big = r.read_inode(6).unwrap();
        let bigdata = r.read_file_vec(&big).unwrap();
        assert_eq!(bigdata.len(), 5000);
        assert!(bigdata[..4096].iter().all(|&c| c == b'A'));
        assert!(bigdata[4096..].iter().all(|&c| c == b'B'));

        // extract checks
        let out = dir.path().join("out");
        std::fs::create_dir_all(&out).unwrap();
        extract(&img_path, &out).unwrap();
        let base = out.join("test");
        assert_eq!(std::fs::read(base.join("hello.txt")).unwrap(), b"hello f2fs\n");
        let big_out = std::fs::read(base.join("big.bin")).unwrap();
        assert_eq!(big_out.len(), 5000);
        assert_eq!(std::fs::read(base.join("sub/inner.txt")).unwrap(), b"inner");
        #[cfg(unix)]
        {
            let target = std::fs::read_link(base.join("link")).unwrap();
            assert_eq!(target.to_string_lossy(), "hello.txt");
        }
        let fs_config = std::fs::read_to_string(out.join("config/test_fs_config")).unwrap();
        assert!(fs_config.contains("test/hello.txt 1000 1001 0644"), "fs_config:\n{}", fs_config);
        assert!(fs_config.contains("test/sub/inner.txt 1000 1001 0644"));
        let contexts = std::fs::read_to_string(out.join("config/test_file_contexts")).unwrap();
        assert!(contexts.contains("u:object_r:system_file:s0"), "contexts:\n{}", contexts);
        // file_contexts paths are regex patterns: '.' may be escaped.
        assert!(contexts.contains("hello.txt") || contexts.contains("hello\\.txt"), "contexts:\n{}", contexts);
        let info = std::fs::read_to_string(out.join("config/test_f2fs_info")).unwrap();
        assert!(info.contains("33554432"), "f2fs_info (8192 blocks * 4096):\n{}", info);
    }
}
