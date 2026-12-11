//! F2FS on-disk structures (little-endian, packed layouts as in f2fs_fs.h).

pub mod extract;
pub mod reader;

#[allow(dead_code)]
pub(crate) mod layout {
    use super::*;

    pub(crate) fn u16_at(b: &[u8], o: usize) -> u16 { u16::from_le_bytes([b[o], b[o + 1]]) }
    pub(crate) fn u32_at(b: &[u8], o: usize) -> u32 { u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) }
    pub(crate) fn u64_at(b: &[u8], o: usize) -> u64 { u64::from_le_bytes([b[o], b[o+1], b[o+2], b[o+3], b[o+4], b[o+5], b[o+6], b[o+7]]) }
    pub(crate) fn put_u16(b: &mut [u8], o: usize, v: u16) { b[o..o+2].copy_from_slice(&v.to_le_bytes()); }
    pub(crate) fn put_u32(b: &mut [u8], o: usize, v: u32) { b[o..o+4].copy_from_slice(&v.to_le_bytes()); }
    pub(crate) fn put_u64(b: &mut [u8], o: usize, v: u64) { b[o..o+8].copy_from_slice(&v.to_le_bytes()); }
    pub fn _unused() { let _ = (u16_at, u32_at, u64_at, put_u16, put_u32, put_u64); }
}

pub const F2FS_SUPER_MAGIC: u32 = 0xF2F52010;
pub const F2FS_XATTR_MAGIC: u32 = 0xF2F20001;
pub const BLOCK_SIZE_DEFAULT: u32 = 4096;
pub const SUPER_OFFSET: u64 = 1024;

pub const NEW_ADDR: u32 = 0xFFFF_FFFF;
pub const NULL_ADDR: u32 = 0;
pub const COMPRESS_ADDR: u32 = 0xFFFF_FFFE;

pub const F2FS_INLINE_XATTR: u8 = 0x01;
pub const F2FS_INLINE_DATA: u8 = 0x02;
pub const F2FS_INLINE_DENTRY: u8 = 0x04;
pub const F2FS_DATA_EXIST: u8 = 0x08;
pub const F2FS_INLINE_DOTS: u8 = 0x10;
pub const F2FS_EXTRA_ATTR: u8 = 0x20;
pub const F2FS_PIN_FILE: u8 = 0x40;
pub const F2FS_COMPRESS_RELEASED: u8 = 0x80;

pub const F2FS_COMPR_FL: u32 = 0x4;
pub const F2FS_ENCRYPT_FL: u32 = 0x0000_0800;
pub const F2FS_NODUMP_FL: u32 = 0x0000_0040;

pub const CP_COMPACT_SUM_FLAG: u32 = 0x20;

pub const DEFAULT_INLINE_XATTR_ADDRS: usize = 50;
pub const ADDRS_PER_INODE_RAW: usize = 923;
pub const ADDRS_PER_BLOCK: usize = 1018;
pub const NIDS_PER_BLOCK: usize = 1018;
pub const NAT_ENTRY_PER_BLOCK: usize = 455;
pub const NAT_ENTRY_SIZE: usize = 9;
pub const NR_DENTRY_IN_BLOCK: usize = 214;
pub const DENTRY_SIZE: usize = 11;
pub const F2FS_SLOT_LEN: usize = 8;
pub const F2FS_NAME_LEN: usize = 255;

/// Journal inside a normal summary block: 340 summary entries * 8 bytes.
pub const SUMMARY_ENTRY_SIZE: usize = 8;
pub const ENTRIES_IN_SUM_BLOCK: usize = 340;
pub const SUMMARY_JOURNAL_OFFSET: usize = ENTRIES_IN_SUM_BLOCK * SUMMARY_ENTRY_SIZE; // 2720
pub const JOURNAL_ENTRY_SIZE: usize = 13; // nid u32 + nat entry 9

/// Real struct f2fs_inode (f2fs_fs.h): i_name[255]@92..347,
/// i_dir_level@347, i_ext{fofs@348, blkaddr@352, len@356} (12 bytes),
/// so i_addr[0] is at 360. Reading at 356 shifted i_addr by one slot:
/// i_ext.len (0) became i_addr[0] and the real i_addr[0] (e.g. 5632
/// for the root dir) appeared at i_addr[1], so logical block 0
/// resolved to NULL_ADDR and read_dir returned no entries.
pub const INODE_I_ADDR_OFF: usize = 360;
pub const INODE_I_NID_OFF: usize = INODE_I_ADDR_OFF + ADDRS_PER_INODE_RAW * 4; // 4052
pub const NODE_FOOTER_OFF: usize = 4072; // INODE_I_NID_OFF + 5*4

#[derive(Debug, Clone)]
pub struct Superblock {
    pub magic: u32,
    pub major_ver: u16,
    pub minor_ver: u16,
    pub log_sectorsize: u32,
    pub log_sectors_per_block: u32,
    pub log_blocksize: u32,
    pub log_blocks_per_seg: u32,
    pub segs_per_sec: u32,
    pub secs_per_zone: u32,
    pub checksum_offset: u32,
    pub block_count: u64,
    pub section_count: u32,
    pub segment_count: u32,
    pub segment_count_ckpt: u32,
    pub segment_count_sit: u32,
    pub segment_count_nat: u32,
    pub segment_count_ssa: u32,
    pub segment_count_main: u32,
    pub segment0_blkaddr: u32,
    pub cp_blkaddr: u32,
    pub sit_blkaddr: u32,
    pub nat_blkaddr: u32,
    pub ssa_blkaddr: u32,
    pub main_blkaddr: u32,
    pub root_ino: u32,
    pub node_ino: u32,
    pub meta_ino: u32,
    pub uuid: [u8; 16],
    pub volume_name: Vec<u16>,
    pub extension_count: u32,
    pub extension_list: [u8; 64],
    pub cp_payload: u32,
    pub version: u16,
    pub init_version: u16,
    pub feature: u32,
    pub encryption_level: u8,
    pub encrypt_pw_salt: [u8; 16],
    pub devs: u32,
    pub hot_ext_count: u16,
    pub s_encoding: u16,
    pub s_encoding_flags: u16,
}

impl Superblock {
    pub fn parse(b: &[u8]) -> Option<Self> {
        use layout::*;
        if b.len() < 1250 || u32_at(b, 0) != F2FS_SUPER_MAGIC { return None; }
        let mut uuid = [0u8; 16]; uuid.copy_from_slice(&b[108..124]);
        let mut extension_list = [0u8; 64]; extension_list.copy_from_slice(&b[1152..1216]);
        let mut encrypt_pw_salt = [0u8; 16];
        if b.len() >= 1245 { encrypt_pw_salt.copy_from_slice(&b[1229..1245]); }
        let volume_name: Vec<u16> = (0..512).map(|i| u16_at(b, 124 + i * 2)).collect();
        Some(Self {
            magic: u32_at(b, 0), major_ver: u16_at(b, 4), minor_ver: u16_at(b, 6),
            log_sectorsize: u32_at(b, 8), log_sectors_per_block: u32_at(b, 12),
            log_blocksize: u32_at(b, 16), log_blocks_per_seg: u32_at(b, 20),
            segs_per_sec: u32_at(b, 24), secs_per_zone: u32_at(b, 28),
            checksum_offset: u32_at(b, 32), block_count: u64_at(b, 36),
            section_count: u32_at(b, 44), segment_count: u32_at(b, 48),
            segment_count_ckpt: u32_at(b, 52), segment_count_sit: u32_at(b, 56),
            segment_count_nat: u32_at(b, 60), segment_count_ssa: u32_at(b, 64),
            segment_count_main: u32_at(b, 68), segment0_blkaddr: u32_at(b, 72),
            cp_blkaddr: u32_at(b, 76), sit_blkaddr: u32_at(b, 80),
            nat_blkaddr: u32_at(b, 84), ssa_blkaddr: u32_at(b, 88),
            main_blkaddr: u32_at(b, 92), root_ino: u32_at(b, 96),
            node_ino: u32_at(b, 100), meta_ino: u32_at(b, 104), uuid,
            volume_name, extension_count: u32_at(b, 1148), extension_list,
            cp_payload: u32_at(b, 1216), version: u16_at(b, 1220),
            init_version: u16_at(b, 1222), feature: u32_at(b, 1224),
            encryption_level: b[1228], encrypt_pw_salt,
            devs: if b.len() >= 1249 { u32_at(b, 1245) } else { 0 },
            hot_ext_count: 0, s_encoding: 0, s_encoding_flags: 0,
        })
    }
    pub fn block_size(&self) -> u32 { 1u32 << if self.log_blocksize == 0 { 12 } else { self.log_blocksize } }
    pub fn blocks_per_seg(&self) -> u32 { 1u32 << if self.log_blocks_per_seg == 0 { 9 } else { self.log_blocks_per_seg } }
}

#[derive(Debug, Clone, Default)]
pub struct Checkpoint {
    pub checkpoint_ver: u64,
    pub user_block_count: u64,
    pub valid_block_count: u64,
    pub rsvd_segment_count: u32,
    pub overprov_segment_count: u32,
    pub free_segment_count: u32,
    pub cur_node_segno: [u32; 8],
    pub cur_node_blkoff: [u16; 8],
    pub cur_data_segno: [u32; 8],
    pub cur_data_blkoff: [u16; 8],
    pub ckpt_flags: u32,
    pub cp_pack_total_block_count: u32,
    pub cp_pack_start_sum: u32,
    pub cp_pack_end_sum: u32,
    pub valid_node_count: u32,
    pub valid_inode_count: u32,
    pub next_free_nid: u32,
    pub sit_ver_bitmap_bytesize: u32,
    pub nat_ver_bitmap_bytesize: u32,
    pub checksum_offset: u32,
    pub elapsed_time: u64,
    pub alloc_type: [u32; 16],
}

pub const CKPT_BITMAP_OFF: usize = 244;

impl Checkpoint {
    pub fn parse(b: &[u8]) -> Option<Self> {
        use layout::*;
        if b.len() < CKPT_BITMAP_OFF { return None; }
        let mut c = Self::default();
        c.checkpoint_ver = u64_at(b, 0);
        c.user_block_count = u64_at(b, 8);
        c.valid_block_count = u64_at(b, 16);
        c.rsvd_segment_count = u32_at(b, 24);
        c.overprov_segment_count = u32_at(b, 28);
        c.free_segment_count = u32_at(b, 32);
        // Real struct f2fs_checkpoint (f2fs_fs.h, packed):
        //   36: cur_node_segno[8] u32, 68: cur_node_blkoff[8] u16,
        //   84: cur_data_segno[8] u32, 116: cur_data_blkoff[8] u16,
        //   132: ckpt_flags, 136: cp_pack_total_block_count,
        //   140: cp_pack_start_sum, 144: cp_pack_end_sum,
        //   148: valid_node_count, 152: valid_inode_count,
        //   156: next_free_nid, 160: sit_ver_bitmap_bytesize,
        //   164: nat_ver_bitmap_bytesize, 168: checksum_offset,
        //   172: elapsed_time u64, 180: alloc_type[16] u32,
        //   244: sit_nat_version_bitmap[]
        // Omitting cp_pack_end_sum shifted sit/nat bitmap sizes by one
        // field: the NAT version bitmap was sliced from the wrong
        // offset, so ver_bit selected the unwritten duplicate NAT
        // block for most nids (root survived only via the NAT journal).
        for i in 0..8 { c.cur_node_segno[i] = u32_at(b, 36 + i * 4); c.cur_node_blkoff[i] = u16_at(b, 68 + i * 2); }
        for i in 0..8 { c.cur_data_segno[i] = u32_at(b, 84 + i * 4); c.cur_data_blkoff[i] = u16_at(b, 116 + i * 2); }
        c.ckpt_flags = u32_at(b, 132);
        c.cp_pack_total_block_count = u32_at(b, 136);
        c.cp_pack_start_sum = u32_at(b, 140);
        c.cp_pack_end_sum = u32_at(b, 144);
        c.valid_node_count = u32_at(b, 148);
        c.valid_inode_count = u32_at(b, 152);
        c.next_free_nid = u32_at(b, 156);
        c.sit_ver_bitmap_bytesize = u32_at(b, 160);
        c.nat_ver_bitmap_bytesize = u32_at(b, 164);
        c.checksum_offset = u32_at(b, 168);
        c.elapsed_time = u64_at(b, 172);
        for i in 0..16 { c.alloc_type[i] = if b.len() >= 184 + i * 4 { u32_at(b, 180 + i * 4) } else { 0 }; }
        Some(c)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NatEntry { pub version: u8, pub ino: u32, pub block_addr: u32 }

impl NatEntry {
    pub fn parse(b: &[u8]) -> Self {
        use layout::*;
        if b.len() < 9 { return Self::default(); }
        Self { version: b[0], ino: u32_at(b, 1), block_addr: u32_at(b, 5) }
    }
    pub fn write_to(&self, b: &mut [u8], o: usize) {
        use layout::*;
        b[o] = self.version; put_u32(b, o + 1, self.ino); put_u32(b, o + 5, self.block_addr);
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct NodeFooter { pub nid: u32, pub ino: u32, pub flag: u32, pub cp_ver: u32, pub next_blkaddr: u32 }
impl NodeFooter {
    pub fn parse(b: &[u8]) -> Self {
        use layout::*;
        if b.len() < NODE_FOOTER_OFF + 20 { return Self::default(); }
        Self { nid: u32_at(b, NODE_FOOTER_OFF), ino: u32_at(b, NODE_FOOTER_OFF + 4), flag: u32_at(b, NODE_FOOTER_OFF + 8), cp_ver: u32_at(b, NODE_FOOTER_OFF + 12), next_blkaddr: u32_at(b, NODE_FOOTER_OFF + 16) }
    }
}

#[derive(Debug, Clone, Default)]
pub struct F2fsInode {
    pub i_mode: u16, pub i_advise: u8, pub i_inline: u8,
    pub i_uid: u32, pub i_gid: u32, pub i_links: u32,
    pub i_size: u64, pub i_blocks: u64,
    pub i_atime: u64, pub i_ctime: u64, pub i_mtime: u64,
    pub i_current_depth: u32, pub i_xattr_nid: u32, pub i_flags: u32,
    pub i_pino: u32, pub i_namelen: u32, pub i_name: Vec<u8>,
    pub i_dir_level: u8, pub i_ext_blkaddr: u32, pub i_ext_len: u32,
    pub i_addr: Vec<u32>, pub i_nid: [u32; 5],
    // extra attr (when F2FS_EXTRA_ATTR)
    pub i_extra_isize: u16, pub i_inline_xattr_size_field: u16,
    pub i_projid: u32, pub i_inode_checksum: u32, pub i_crtime: u64,
    pub i_compr_blocks: u32, pub i_compress_algorithm: u8,
    pub i_log_cluster_size: u8, pub i_compress_flag: u8,
}

impl F2fsInode {
    pub fn parse(b: &[u8]) -> Self {
        use layout::*;
        let mut inode = Self::default();
        if b.len() < INODE_I_NID_OFF + 20 { return inode; }
        inode.i_mode = u16_at(b, 0); inode.i_advise = b[2]; inode.i_inline = b[3];
        inode.i_uid = u32_at(b, 4); inode.i_gid = u32_at(b, 8); inode.i_links = u32_at(b, 12);
        inode.i_size = u64_at(b, 16); inode.i_blocks = u64_at(b, 24);
        inode.i_atime = u64_at(b, 32); inode.i_ctime = u64_at(b, 40); inode.i_mtime = u64_at(b, 48);
        // i_generation@68 is skipped; i_current_depth@72, i_xattr_nid@76,
        // i_flags@80, i_pino@84, i_namelen@88, i_name@92, i_dir_level@347,
        // i_ext.blkaddr@352, i_ext.len@356 (fofs@348 is not blkaddr).
        inode.i_current_depth = u32_at(b, 72); inode.i_xattr_nid = u32_at(b, 76);
        inode.i_flags = u32_at(b, 80); inode.i_pino = u32_at(b, 84); inode.i_namelen = u32_at(b, 88);
        let nl = inode.i_namelen.min(255) as usize;
        inode.i_name = b[92..92 + nl].to_vec();
        inode.i_dir_level = b[347]; inode.i_ext_blkaddr = u32_at(b, 352); inode.i_ext_len = u32_at(b, 356);
        inode.i_addr = (0..ADDRS_PER_INODE_RAW).map(|i| u32_at(b, INODE_I_ADDR_OFF + i * 4)).collect();
        for i in 0..5 { inode.i_nid[i] = u32_at(b, INODE_I_NID_OFF + i * 4); }
        if inode.i_inline & F2FS_EXTRA_ATTR != 0 {
            inode.i_extra_isize = u16_at(b, INODE_I_ADDR_OFF);
            inode.i_inline_xattr_size_field = u16_at(b, INODE_I_ADDR_OFF + 2);
            inode.i_projid = u32_at(b, INODE_I_ADDR_OFF + 4);
            inode.i_inode_checksum = u32_at(b, INODE_I_ADDR_OFF + 8);
            inode.i_crtime = u64_at(b, INODE_I_ADDR_OFF + 12);
            inode.i_compr_blocks = u32_at(b, INODE_I_ADDR_OFF + 20);
            inode.i_compress_algorithm = b[INODE_I_ADDR_OFF + 24];
            inode.i_log_cluster_size = b[INODE_I_ADDR_OFF + 25];
            inode.i_compress_flag = b[INODE_I_ADDR_OFF + 26];
        }
        inode
    }
    pub fn extra_words(&self) -> usize {
        if self.i_inline & F2FS_EXTRA_ATTR != 0 { (self.i_extra_isize as usize + 3) / 4 } else { 0 }
    }
    pub fn inline_xattr_words(&self) -> usize {
        if self.i_inline & F2FS_INLINE_XATTR == 0 { return 0; }
        if self.i_inline & F2FS_EXTRA_ATTR != 0 {
            if self.i_inline_xattr_size_field != 0 { return self.i_inline_xattr_size_field as usize; }
            DEFAULT_INLINE_XATTR_ADDRS
        } else { DEFAULT_INLINE_XATTR_ADDRS }
    }
    pub fn addrs_per_inode(&self) -> usize {
        ADDRS_PER_INODE_RAW.saturating_sub(self.extra_words()).saturating_sub(self.inline_xattr_words())
    }
    /// Bytes available for inline data/dentry (first addr slot is reserved).
    pub fn max_inline_data(&self) -> usize {
        self.addrs_per_inode().saturating_sub(1) * 4
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Dentry { pub hash: u32, pub ino: u32, pub name_len: u16, pub file_type: u8 }

pub fn parse_dentry_block(b: &[u8], out: &mut Vec<(Dentry, Vec<u8>)>) {
    use layout::*;
    if b.len() < 4096 { return; }
    let bitmap = &b[0..27];
    let dentries_off = 30usize;
    let filenames_off = dentries_off + NR_DENTRY_IN_BLOCK * DENTRY_SIZE;
    // Slots are allocated per filename, not per entry: a name of
    // len>8 occupies ceil(len/8) consecutive slots (bitmap bits set
    // for every occupied slot, valid dentry only in the first).
    // Advance past the whole span so continuation slots (whose
    // dentry bytes are unused) are never parsed as entries.
    let mut i = 0usize;
    while i < NR_DENTRY_IN_BLOCK {
        if bitmap[i / 8] & (1 << (i % 8)) == 0 { i += 1; continue; }
        let o = dentries_off + i * DENTRY_SIZE;
        let d = Dentry { hash: u32_at(b, o), ino: u32_at(b, o + 4), name_len: u16_at(b, o + 8), file_type: b[o + 10] };
        if d.ino == 0 || d.name_len == 0 || d.name_len as usize > F2FS_NAME_LEN { i += 1; continue; }
        let nl = d.name_len as usize;
        let fo = filenames_off + i * F2FS_SLOT_LEN;
        // name may span multiple 8-byte slots; filenames are contiguous in slot order
        let mut name = Vec::new();
        let mut pos = fo;
        while name.len() < nl && pos + F2FS_SLOT_LEN <= b.len() { name.extend_from_slice(&b[pos..pos + F2FS_SLOT_LEN]); pos += F2FS_SLOT_LEN; }
        name.truncate(nl);
        i += (nl + F2FS_SLOT_LEN - 1) / F2FS_SLOT_LEN;
        if name == b"." || name == b".." { continue; }
        out.push((d, name));
    }
}

#[derive(Debug, Clone, Default)]
pub struct XattrEntry { pub e_name_index: u8, pub name: Vec<u8>, pub value: Vec<u8> }

pub const XATTR_HEADER_SIZE: usize = 24; // magic u32 + refcount u32 + reserved[4] u32

pub fn parse_xattrs(buf: &[u8]) -> Vec<XattrEntry> {
    use layout::*;
    let mut out = Vec::new();
    if buf.len() < XATTR_HEADER_SIZE || u32_at(buf, 0) != F2FS_XATTR_MAGIC { return out; }
    let mut o = XATTR_HEADER_SIZE;
    while o + 4 <= buf.len() {
        let idx = buf[o]; let nlen = buf[o + 1] as usize; let vlen = u16_at(buf, o + 2) as usize;
        if nlen == 0 && vlen == 0 && idx == 0 { break; }
        let name_start = o + 4;
        let val_start = name_start + nlen;
        let end = val_start + vlen;
        if end > buf.len() { break; }
        out.push(XattrEntry { e_name_index: idx, name: buf[name_start..val_start].to_vec(), value: buf[val_start..end].to_vec() });
        let total = 4 + nlen + vlen;
        o += (total + 3) & !3;
    }
    out
}
