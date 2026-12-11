pub mod extract;
pub mod reader;

pub const EXT4_SUPER_MAGIC: u16 = 0xEF53;
pub const EXTENT_MAGIC: u16 = 0xF30A;
pub const XATTR_MAGIC: u32 = 0xEA02_0000;

pub const EXT4_EXTENTS_FL: u32 = 0x0008_0000;
pub const EXT4_INLINE_DATA_FL: u32 = 0x1000_0000;
pub const EXT4_HUGE_FILE_FL: u32 = 0x0004_0000;
pub const EXT4_EA_INODE_FL: u32 = 0x0040_0000;

pub const DT_UNKNOWN: u8 = 0;
pub const DT_REG: u8 = 1;
pub const DT_DIR: u8 = 2;
pub const DT_CHR: u8 = 3;
pub const DT_BLK: u8 = 4;
pub const DT_FIFO: u8 = 5;
pub const DT_SOCK: u8 = 6;
pub const DT_LNK: u8 = 7;

pub mod compat {
    pub const DIR_PREALLOC: u32 = 0x0001;
    pub const IMAGIC: u32 = 0x0002;
    pub const HAS_JOURNAL: u32 = 0x0004;
    pub const EXT_ATTR: u32 = 0x0008;
    pub const RESIZE_INODE: u32 = 0x0010;
    pub const DIR_INDEX: u32 = 0x0020;
    pub const SPARSE_SUPER2: u32 = 0x0200;
}

pub mod incompat {
    pub const COMPRESSION: u32 = 0x0001;
    pub const FILETYPE: u32 = 0x0002;
    pub const RECOVER: u32 = 0x0004;
    pub const JOURNAL_DEV: u32 = 0x0008;
    pub const META_BG: u32 = 0x0010;
    pub const EXTENTS: u32 = 0x0040;
    pub const FLEX_BG: u32 = 0x0200;
    pub const EA_INODE: u32 = 0x0400;
    pub const DIRDATA: u32 = 0x1000;
    pub const BG_USE_META_CSUM: u32 = 0x2000;
    pub const LARGEDIR: u32 = 0x4000;
    pub const INLINE_DATA: u32 = 0x8000;
    pub const ENCRYPT: u32 = 0x1_0000;
    pub const CASEFOLD: u32 = 0x2_0000;
    pub const _64BIT: u32 = 0x0080;
}

pub mod ro_compat {
    pub const SPARSE_SUPER: u32 = 0x0001;
    pub const LARGE_FILE: u32 = 0x0002;
    pub const BTREE_DIR: u32 = 0x0004;
    pub const HUGE_FILE: u32 = 0x0008;
    pub const GDT_CSUM: u32 = 0x0010;
    pub const DIR_NLINK: u32 = 0x0020;
    pub const EXTRA_ISIZE: u32 = 0x0040;
    pub const QUOTA: u32 = 0x0100;
    pub const BIGALLOC: u32 = 0x0200;
    pub const METADATA_CSUM: u32 = 0x0400;
    pub const REPLICA: u32 = 0x0800;
    pub const READONLY: u32 = 0x1000;
    pub const PROJECT: u32 = 0x2000;
}

fn rd_u16(b: &[u8], off: usize) -> u16 {
    if off + 2 > b.len() {
        return 0;
    }
    u16::from_le_bytes([b[off], b[off + 1]])
}
fn rd_u32(b: &[u8], off: usize) -> u32 {
    if off + 4 > b.len() {
        return 0;
    }
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
fn rd_u64(b: &[u8], off: usize) -> u64 {
    if off + 8 > b.len() {
        return 0;
    }
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[off..off + 8]);
    u64::from_le_bytes(a)
}
fn wr_u16(b: &mut [u8], off: usize, v: u16) {
    if off + 2 <= b.len() {
        b[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }
}
fn wr_u32(b: &mut [u8], off: usize, v: u32) {
    if off + 4 <= b.len() {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
}
fn wr_u64(b: &mut [u8], off: usize, v: u64) {
    if off + 8 <= b.len() {
        b[off..off + 8].copy_from_slice(&v.to_le_bytes());
    }
}
fn rd_i16(b: &[u8], off: usize) -> i16 {
    rd_u16(b, off) as i16
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Superblock {
    pub inodes_count: u32,
    pub blocks_count_lo: u32,
    pub r_blocks_count_lo: u32,
    pub free_blocks_count_lo: u32,
    pub free_inodes_count: u32,
    pub first_data_block: u32,
    pub log_block_size: u32,
    pub log_cluster_size: u32,
    pub blocks_per_group: u32,
    pub clusters_per_group: u32,
    pub inodes_per_group: u32,
    pub mnt_count: u16,
    pub max_mnt_count: i16,
    pub magic: u16,
    pub state: u16,
    pub errors: u16,
    pub minor_rev_level: u16,
    pub lastcheck: u32,
    pub checkinterval: u32,
    pub creator_os: u32,
    pub rev_level: u32,
    pub def_resuid: u16,
    pub def_resgid: u16,
    pub first_ino: u32,
    pub inode_size: u16,
    pub block_group_nr: u16,
    pub feature_compat: u32,
    pub feature_incompat: u32,
    pub feature_ro_compat: u32,
    pub uuid: [u8; 16],
    pub volume_name: [u8; 16],
    pub last_mounted: [u8; 64],
    pub algorithm_usage_bitmap: u32,
    pub prealloc_blocks: u8,
    pub prealloc_dir_blocks: u8,
    pub reserved_gdt_blocks: u16,
    pub journal_inum: u32,
    pub journal_dev: u32,
    pub last_orphan: u32,
    pub hash_seed: [u32; 4],
    pub def_hash_version: u8,
    pub jnl_backup_type: u8,
    pub desc_size: u16,
    pub default_mount_opts: u32,
    pub first_meta_bg: u32,
    pub mkfs_time: u32,
    pub jnl_blocks: [u32; 17],
    pub blocks_count_hi: u32,
    pub r_blocks_count_hi: u32,
    pub free_blocks_count_hi: u32,
    pub min_extra_isize: u16,
    pub want_extra_isize: u16,
    pub flags: u32,
}

impl Default for Superblock {
    fn default() -> Self {
        Superblock {
            inodes_count: 0,
            blocks_count_lo: 0,
            r_blocks_count_lo: 0,
            free_blocks_count_lo: 0,
            free_inodes_count: 0,
            first_data_block: 0,
            log_block_size: 0,
            log_cluster_size: 0,
            blocks_per_group: 0,
            clusters_per_group: 0,
            inodes_per_group: 0,
            mnt_count: 0,
            max_mnt_count: 0,
            magic: 0,
            state: 0,
            errors: 0,
            minor_rev_level: 0,
            lastcheck: 0,
            checkinterval: 0,
            creator_os: 0,
            rev_level: 0,
            def_resuid: 0,
            def_resgid: 0,
            first_ino: 0,
            inode_size: 0,
            block_group_nr: 0,
            feature_compat: 0,
            feature_incompat: 0,
            feature_ro_compat: 0,
            uuid: [0; 16],
            volume_name: [0; 16],
            last_mounted: [0; 64],
            algorithm_usage_bitmap: 0,
            prealloc_blocks: 0,
            prealloc_dir_blocks: 0,
            reserved_gdt_blocks: 0,
            journal_inum: 0,
            journal_dev: 0,
            last_orphan: 0,
            hash_seed: [0; 4],
            def_hash_version: 0,
            jnl_backup_type: 0,
            desc_size: 0,
            default_mount_opts: 0,
            first_meta_bg: 0,
            mkfs_time: 0,
            jnl_blocks: [0; 17],
            blocks_count_hi: 0,
            r_blocks_count_hi: 0,
            free_blocks_count_hi: 0,
            min_extra_isize: 0,
            want_extra_isize: 0,
            flags: 0,
        }
    }
}

impl Superblock {
    pub fn parse(b: &[u8]) -> crate::Result<Self> {
        if b.len() < 0x158 {
            return Err(crate::DnaError::format("ext4 superblock too short"));
        }
        let mut s = Superblock::default();
        s.inodes_count = rd_u32(b, 0x00);
        s.blocks_count_lo = rd_u32(b, 0x04);
        s.r_blocks_count_lo = rd_u32(b, 0x08);
        s.free_blocks_count_lo = rd_u32(b, 0x0C);
        s.free_inodes_count = rd_u32(b, 0x10);
        s.first_data_block = rd_u32(b, 0x14);
        s.log_block_size = rd_u32(b, 0x18);
        s.log_cluster_size = rd_u32(b, 0x1C);
        s.blocks_per_group = rd_u32(b, 0x20);
        s.clusters_per_group = rd_u32(b, 0x24);
        s.inodes_per_group = rd_u32(b, 0x28);
        // On-disk layout (e2fsprogs/mke2fs): 0x2C s_prblocks_count_lo (u32)
        // and 0x30 s_wtime (u32) precede s_mnt_count. Omitting them shifted
        // every field from s_magic on by 8 (magic read as 0x444 at 0x30,
        // whereas real images have 0xEF53 at 0x38).
        s.mnt_count = rd_u16(b, 0x34);
        s.max_mnt_count = rd_i16(b, 0x36);
        s.magic = rd_u16(b, 0x38);
        s.state = rd_u16(b, 0x3A);
        s.errors = rd_u16(b, 0x3C);
        s.minor_rev_level = rd_u16(b, 0x3E);
        s.lastcheck = rd_u32(b, 0x40);
        s.checkinterval = rd_u32(b, 0x44);
        s.creator_os = rd_u32(b, 0x48);
        s.rev_level = rd_u32(b, 0x4C);
        s.def_resuid = rd_u16(b, 0x50);
        s.def_resgid = rd_u16(b, 0x52);
        s.first_ino = rd_u32(b, 0x54);
        s.inode_size = rd_u16(b, 0x58);
        s.block_group_nr = rd_u16(b, 0x5A);
        s.feature_compat = rd_u32(b, 0x5C);
        s.feature_incompat = rd_u32(b, 0x60);
        s.feature_ro_compat = rd_u32(b, 0x64);
        if b.len() >= 0x78 {
            s.uuid.copy_from_slice(&b[0x68..0x78]);
        }
        if b.len() >= 0x88 {
            s.volume_name.copy_from_slice(&b[0x78..0x88]);
        }
        if b.len() >= 0xC8 {
            s.last_mounted.copy_from_slice(&b[0x88..0xC8]);
        }
        s.algorithm_usage_bitmap = rd_u32(b, 0xC8);
        s.prealloc_blocks = b.get(0xCC).copied().unwrap_or(0);
        s.prealloc_dir_blocks = b.get(0xCD).copied().unwrap_or(0);
        s.reserved_gdt_blocks = rd_u16(b, 0xCE);
        // 0xD0..0xDF are zero/reserved in mke2fs 1.47 images; journal
        // fields follow at 0xE0 (s_journal_inum=8 in reference image),
        // then s_hash_seed at 0xEC, def_hash/backup at 0xFC/0xFD and
        // s_desc_size at 0xFE (already correct below).
        s.journal_inum = rd_u32(b, 0xE0);
        s.journal_dev = rd_u32(b, 0xE4);
        s.last_orphan = rd_u32(b, 0xE8);
        for i in 0..4 {
            s.hash_seed[i] = rd_u32(b, 0xEC + i * 4);
        }
        s.def_hash_version = b.get(0xFC).copied().unwrap_or(0);
        s.jnl_backup_type = b.get(0xFD).copied().unwrap_or(0);
        s.desc_size = rd_u16(b, 0xFE);
        s.default_mount_opts = rd_u32(b, 0x100);
        s.first_meta_bg = rd_u32(b, 0x104);
        s.mkfs_time = rd_u32(b, 0x108);
        for i in 0..17 {
            s.jnl_blocks[i] = rd_u32(b, 0x10C + i * 4);
        }
        s.blocks_count_hi = rd_u32(b, 0x150);
        s.r_blocks_count_hi = rd_u32(b, 0x154);
        s.free_blocks_count_hi = rd_u32(b, 0x158);
        s.min_extra_isize = rd_u16(b, 0x15C);
        s.want_extra_isize = rd_u16(b, 0x15E);
        s.flags = rd_u32(b, 0x160);
        Ok(s)
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = vec![0u8; 1024];
        wr_u32(&mut b, 0x00, self.inodes_count);
        wr_u32(&mut b, 0x04, self.blocks_count_lo);
        wr_u32(&mut b, 0x08, self.r_blocks_count_lo);
        wr_u32(&mut b, 0x0C, self.free_blocks_count_lo);
        wr_u32(&mut b, 0x10, self.free_inodes_count);
        wr_u32(&mut b, 0x14, self.first_data_block);
        wr_u32(&mut b, 0x18, self.log_block_size);
        wr_u32(&mut b, 0x1C, self.log_cluster_size);
        wr_u32(&mut b, 0x20, self.blocks_per_group);
        wr_u32(&mut b, 0x24, self.clusters_per_group);
        wr_u32(&mut b, 0x28, self.inodes_per_group);
        // Mirror parse(): 0x2C prblocks_lo and 0x30 wtime left zero.
        wr_u16(&mut b, 0x34, self.mnt_count);
        wr_u16(&mut b, 0x36, self.max_mnt_count as u16);
        wr_u16(&mut b, 0x38, self.magic);
        wr_u16(&mut b, 0x3A, self.state);
        wr_u16(&mut b, 0x3C, self.errors);
        wr_u16(&mut b, 0x3E, self.minor_rev_level);
        wr_u32(&mut b, 0x40, self.lastcheck);
        wr_u32(&mut b, 0x44, self.checkinterval);
        wr_u32(&mut b, 0x48, self.creator_os);
        wr_u32(&mut b, 0x4C, self.rev_level);
        wr_u16(&mut b, 0x50, self.def_resuid);
        wr_u16(&mut b, 0x52, self.def_resgid);
        wr_u32(&mut b, 0x54, self.first_ino);
        wr_u16(&mut b, 0x58, self.inode_size);
        wr_u16(&mut b, 0x5A, self.block_group_nr);
        wr_u32(&mut b, 0x5C, self.feature_compat);
        wr_u32(&mut b, 0x60, self.feature_incompat);
        wr_u32(&mut b, 0x64, self.feature_ro_compat);
        b[0x68..0x78].copy_from_slice(&self.uuid);
        b[0x78..0x88].copy_from_slice(&self.volume_name);
        b[0x88..0xC8].copy_from_slice(&self.last_mounted);
        wr_u32(&mut b, 0xC8, self.algorithm_usage_bitmap);
        b[0xCC] = self.prealloc_blocks;
        b[0xCD] = self.prealloc_dir_blocks;
        wr_u16(&mut b, 0xCE, self.reserved_gdt_blocks);
        wr_u32(&mut b, 0xE0, self.journal_inum);
        wr_u32(&mut b, 0xE4, self.journal_dev);
        wr_u32(&mut b, 0xE8, self.last_orphan);
        for i in 0..4 {
            wr_u32(&mut b, 0xEC + i * 4, self.hash_seed[i]);
        }
        b[0xFC] = self.def_hash_version;
        b[0xFD] = self.jnl_backup_type;
        wr_u16(&mut b, 0xFE, self.desc_size);
        wr_u32(&mut b, 0x100, self.default_mount_opts);
        wr_u32(&mut b, 0x104, self.first_meta_bg);
        wr_u32(&mut b, 0x108, self.mkfs_time);
        for i in 0..17 {
            wr_u32(&mut b, 0x10C + i * 4, self.jnl_blocks[i]);
        }
        wr_u32(&mut b, 0x150, self.blocks_count_hi);
        wr_u32(&mut b, 0x154, self.r_blocks_count_hi);
        wr_u32(&mut b, 0x158, self.free_blocks_count_hi);
        wr_u16(&mut b, 0x15C, self.min_extra_isize);
        wr_u16(&mut b, 0x15E, self.want_extra_isize);
        wr_u32(&mut b, 0x160, self.flags);
        b
    }
    pub fn blocks_count(&self) -> u64 {
        self.blocks_count_lo as u64 | ((self.blocks_count_hi as u64) << 32)
    }
    pub fn inode_size_resolved(&self) -> u16 {
        if self.rev_level == 0 {
            128
        } else if self.inode_size == 0 {
            128
        } else {
            self.inode_size
        }
    }
    pub fn is_64bit(&self) -> bool {
        self.feature_incompat & incompat::_64BIT != 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GroupDesc {
    pub block_bitmap: u64,
    pub inode_bitmap: u64,
    pub inode_table: u64,
    pub free_blocks_count: u64,
    pub free_inodes_count: u64,
    pub used_dirs_count: u64,
    pub flags: u16,
    pub exclude_bitmap: u64,
    pub block_bitmap_csum: u32,
    pub inode_bitmap_csum: u32,
    pub itable_unused: u32,
    pub checksum: u16,
}

impl GroupDesc {
    pub fn parse(b: &[u8], desc_size: usize) -> crate::Result<Self> {
        if b.len() < 32 {
            return Err(crate::DnaError::format("group descriptor too short"));
        }
        let mut g = GroupDesc::default();
        g.block_bitmap = rd_u32(b, 0) as u64;
        g.inode_bitmap = rd_u32(b, 4) as u64;
        g.inode_table = rd_u32(b, 8) as u64;
        g.free_blocks_count = rd_u16(b, 12) as u64;
        g.free_inodes_count = rd_u16(b, 14) as u64;
        g.used_dirs_count = rd_u16(b, 16) as u64;
        g.flags = rd_u16(b, 18);
        g.exclude_bitmap = rd_u32(b, 20) as u64;
        g.block_bitmap_csum = rd_u16(b, 24) as u32;
        g.inode_bitmap_csum = rd_u16(b, 26) as u32;
        g.itable_unused = rd_u16(b, 28) as u32;
        g.checksum = rd_u16(b, 30);
        if desc_size >= 64 && b.len() >= 64 {
            g.block_bitmap |= (rd_u32(b, 32) as u64) << 32;
            g.inode_bitmap |= (rd_u32(b, 36) as u64) << 32;
            g.inode_table |= (rd_u32(b, 40) as u64) << 32;
            g.free_blocks_count |= (rd_u16(b, 44) as u64) << 16;
            g.free_inodes_count |= (rd_u16(b, 46) as u64) << 16;
            g.used_dirs_count |= (rd_u16(b, 48) as u64) << 16;
            g.itable_unused |= (rd_u16(b, 50) as u32) << 16;
            g.exclude_bitmap |= (rd_u16(b, 52) as u64) << 32;
            g.block_bitmap_csum |= (rd_u16(b, 54) as u32) << 16;
            g.inode_bitmap_csum |= (rd_u16(b, 56) as u32) << 16;
        }
        Ok(g)
    }
    pub fn to_bytes(&self, desc_size: usize) -> Vec<u8> {
        let n = desc_size.max(32);
        let mut b = vec![0u8; n];
        wr_u32(&mut b, 0, self.block_bitmap as u32);
        wr_u32(&mut b, 4, self.inode_bitmap as u32);
        wr_u32(&mut b, 8, self.inode_table as u32);
        wr_u16(&mut b, 12, self.free_blocks_count as u16);
        wr_u16(&mut b, 14, self.free_inodes_count as u16);
        wr_u16(&mut b, 16, self.used_dirs_count as u16);
        wr_u16(&mut b, 18, self.flags);
        wr_u32(&mut b, 20, self.exclude_bitmap as u32);
        wr_u16(&mut b, 24, self.block_bitmap_csum as u16);
        wr_u16(&mut b, 26, self.inode_bitmap_csum as u16);
        wr_u16(&mut b, 28, self.itable_unused as u16);
        wr_u16(&mut b, 30, self.checksum);
        if n >= 64 {
            wr_u32(&mut b, 32, (self.block_bitmap >> 32) as u32);
            wr_u32(&mut b, 36, (self.inode_bitmap >> 32) as u32);
            wr_u32(&mut b, 40, (self.inode_table >> 32) as u32);
            wr_u16(&mut b, 44, (self.free_blocks_count >> 16) as u16);
            wr_u16(&mut b, 46, (self.free_inodes_count >> 16) as u16);
            wr_u16(&mut b, 48, (self.used_dirs_count >> 16) as u16);
            wr_u16(&mut b, 50, (self.itable_unused >> 16) as u16);
            wr_u16(&mut b, 52, (self.exclude_bitmap >> 32) as u16);
            wr_u16(&mut b, 54, (self.block_bitmap_csum >> 16) as u16);
            wr_u16(&mut b, 56, (self.inode_bitmap_csum >> 16) as u16);
        }
        b
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inode {
    pub mode: u16,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub atime: u32,
    pub ctime: u32,
    pub mtime: u32,
    pub dtime: u32,
    pub links_count: u16,
    pub blocks: u64,
    pub flags: u32,
    pub generation: u32,
    pub file_acl: u64,
    pub extra_isize: u16,
    pub checksum_hi: u16,
    pub i_block: [u8; 60],
}

impl Default for Inode {
    fn default() -> Self {
        Inode {
            mode: 0,
            uid: 0,
            gid: 0,
            size: 0,
            atime: 0,
            ctime: 0,
            mtime: 0,
            dtime: 0,
            links_count: 0,
            blocks: 0,
            flags: 0,
            generation: 0,
            file_acl: 0,
            extra_isize: 0,
            checksum_hi: 0,
            i_block: [0; 60],
        }
    }
}

impl Inode {
    pub fn i_blocks(&self) -> u64 {
        self.blocks
    }
    pub fn is_dir(&self) -> bool {
        self.mode & 0o170000 == 0o040000
    }
    pub fn is_reg(&self) -> bool {
        self.mode & 0o170000 == 0o100000
    }
    pub fn is_symlink(&self) -> bool {
        self.mode & 0o170000 == 0o120000
    }
    pub fn parse(b: &[u8]) -> crate::Result<Self> {
        if b.len() < 128 {
            return Err(crate::DnaError::format("inode too short"));
        }
        let mut ino = Inode::default();
        ino.mode = rd_u16(b, 0);
        let uid_lo = rd_u16(b, 2) as u32;
        let size_lo = rd_u32(b, 4) as u64;
        ino.atime = rd_u32(b, 8);
        ino.ctime = rd_u32(b, 12);
        ino.mtime = rd_u32(b, 16);
        ino.dtime = rd_u32(b, 20);
        let gid_lo = rd_u16(b, 24) as u32;
        ino.links_count = rd_u16(b, 26);
        let blocks_lo = rd_u32(b, 28) as u64;
        ino.flags = rd_u32(b, 32);
        ino.i_block.copy_from_slice(&b[40..100]);
        ino.generation = rd_u32(b, 100);
        let acl_lo = rd_u32(b, 104) as u64;
        let size_hi = rd_u32(b, 108) as u64;
        ino.size = size_lo | (size_hi << 32);
        // osd2 linux2
        let blocks_hi = rd_u16(b, 116) as u64;
        let acl_hi = rd_u16(b, 118) as u64;
        let uid_hi = rd_u16(b, 120) as u32;
        let gid_hi = rd_u16(b, 122) as u32;
        ino.blocks = blocks_lo | (blocks_hi << 32);
        ino.file_acl = acl_lo | (acl_hi << 32);
        ino.uid = uid_lo | (uid_hi << 16);
        ino.gid = gid_lo | (gid_hi << 16);
        if b.len() > 128 {
            ino.extra_isize = rd_u16(b, 128);
            ino.checksum_hi = rd_u16(b, 130);
        }
        Ok(ino)
    }
    pub fn to_bytes(&self, inode_size: usize) -> Vec<u8> {
        let n = inode_size.max(128);
        let mut b = vec![0u8; n];
        wr_u16(&mut b, 0, self.mode);
        wr_u16(&mut b, 2, self.uid as u16);
        wr_u32(&mut b, 4, self.size as u32);
        wr_u32(&mut b, 8, self.atime);
        wr_u32(&mut b, 12, self.ctime);
        wr_u32(&mut b, 16, self.mtime);
        wr_u32(&mut b, 20, self.dtime);
        wr_u16(&mut b, 24, self.gid as u16);
        wr_u16(&mut b, 26, self.links_count);
        wr_u32(&mut b, 28, self.blocks as u32);
        wr_u32(&mut b, 32, self.flags);
        b[40..100].copy_from_slice(&self.i_block);
        wr_u32(&mut b, 100, self.generation);
        wr_u32(&mut b, 104, self.file_acl as u32);
        wr_u32(&mut b, 108, (self.size >> 32) as u32);
        wr_u16(&mut b, 116, (self.blocks >> 32) as u16);
        wr_u16(&mut b, 118, (self.file_acl >> 32) as u16);
        wr_u16(&mut b, 120, (self.uid >> 16) as u16);
        wr_u16(&mut b, 122, (self.gid >> 16) as u16);
        if n > 128 {
            wr_u16(&mut b, 128, self.extra_isize);
            wr_u16(&mut b, 130, self.checksum_hi);
        }
        b
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExtentHeader {
    pub magic: u16,
    pub entries: u16,
    pub max: u16,
    pub depth: u16,
    pub generation: u32,
}
impl ExtentHeader {
    pub fn parse(b: &[u8]) -> crate::Result<Self> {
        if b.len() < 12 {
            return Err(crate::DnaError::format("extent header too short"));
        }
        Ok(ExtentHeader {
            magic: rd_u16(b, 0),
            entries: rd_u16(b, 2),
            max: rd_u16(b, 4),
            depth: rd_u16(b, 6),
            generation: rd_u32(b, 8),
        })
    }
    pub fn to_bytes(&self) -> [u8; 12] {
        let mut b = [0u8; 12];
        wr_u16(&mut b, 0, self.magic);
        wr_u16(&mut b, 2, self.entries);
        wr_u16(&mut b, 4, self.max);
        wr_u16(&mut b, 6, self.depth);
        wr_u32(&mut b, 8, self.generation);
        b
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExtentIdx {
    pub ei_block: u32,
    pub ei_leaf_lo: u32,
    pub ei_leaf_hi: u16,
    pub ei_unused: u16,
}
impl ExtentIdx {
    pub fn leaf(&self) -> u64 {
        self.ei_leaf_lo as u64 | ((self.ei_leaf_hi as u64) << 32)
    }
    pub fn parse(b: &[u8]) -> crate::Result<Self> {
        if b.len() < 12 {
            return Err(crate::DnaError::format("extent idx too short"));
        }
        Ok(ExtentIdx {
            ei_block: rd_u32(b, 0),
            ei_leaf_lo: rd_u32(b, 4),
            ei_leaf_hi: rd_u16(b, 8),
            ei_unused: rd_u16(b, 10),
        })
    }
    pub fn to_bytes(&self) -> [u8; 12] {
        let mut b = [0u8; 12];
        wr_u32(&mut b, 0, self.ei_block);
        wr_u32(&mut b, 4, self.ei_leaf_lo);
        wr_u16(&mut b, 8, self.ei_leaf_hi);
        wr_u16(&mut b, 10, self.ei_unused);
        b
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Extent {
    pub ee_block: u32,
    pub ee_len: u16,
    pub ee_start_hi: u16,
    pub ee_start_lo: u32,
}
impl Extent {
    pub fn start(&self) -> u64 {
        self.ee_start_lo as u64 | ((self.ee_start_hi as u64) << 32)
    }
    pub fn parse(b: &[u8]) -> crate::Result<Self> {
        if b.len() < 12 {
            return Err(crate::DnaError::format("extent too short"));
        }
        Ok(Extent {
            ee_block: rd_u32(b, 0),
            ee_len: rd_u16(b, 4),
            ee_start_hi: rd_u16(b, 6),
            ee_start_lo: rd_u32(b, 8),
        })
    }
    pub fn to_bytes(&self) -> [u8; 12] {
        let mut b = [0u8; 12];
        wr_u32(&mut b, 0, self.ee_block);
        wr_u16(&mut b, 4, self.ee_len);
        wr_u16(&mut b, 6, self.ee_start_hi);
        wr_u32(&mut b, 8, self.ee_start_lo);
        b
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DirEntry {
    pub inode: u32,
    pub rec_len: u16,
    pub name_len: u16,
    pub file_type: u8,
    pub name: Vec<u8>,
}
impl DirEntry {
    pub fn parse(b: &[u8], filetype: bool) -> crate::Result<Self> {
        if b.len() < 8 {
            return Err(crate::DnaError::format("dir entry too short"));
        }
        let inode = rd_u32(b, 0);
        let rec_len = rd_u16(b, 4);
        let (name_len, file_type) = if filetype {
            (b[6] as u16, b[7])
        } else {
            (rd_u16(b, 6), 0u8)
        };
        let end = (8 + name_len as usize).min(b.len());
        let name = if b.len() > 8 { b[8..end].to_vec() } else { Vec::new() };
        Ok(DirEntry {
            inode,
            rec_len,
            name_len,
            file_type,
            name,
        })
    }
    pub fn to_bytes(&self, filetype: bool) -> Vec<u8> {
        let mut b = vec![0u8; 8 + self.name.len()];
        wr_u32(&mut b, 0, self.inode);
        wr_u16(&mut b, 4, self.rec_len);
        if filetype {
            b[6] = self.name_len as u8;
            b[7] = self.file_type;
        } else {
            wr_u16(&mut b, 6, self.name_len);
        }
        b[8..].copy_from_slice(&self.name);
        b
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct XattrHeader {
    pub magic: u32,
    pub refcount: u32,
    pub blocks: u32,
    pub hash: u32,
    pub checksum: u32,
    pub reserved: [u32; 3],
}
impl XattrHeader {
    pub fn parse(b: &[u8]) -> crate::Result<Self> {
        if b.len() < 32 {
            return Err(crate::DnaError::format("xattr header too short"));
        }
        Ok(XattrHeader {
            magic: rd_u32(b, 0),
            refcount: rd_u32(b, 4),
            blocks: rd_u32(b, 8),
            hash: rd_u32(b, 12),
            checksum: rd_u32(b, 16),
            reserved: [rd_u32(b, 20), rd_u32(b, 24), rd_u32(b, 28)],
        })
    }
    pub fn to_bytes(&self) -> [u8; 32] {
        let mut b = [0u8; 32];
        wr_u32(&mut b, 0, self.magic);
        wr_u32(&mut b, 4, self.refcount);
        wr_u32(&mut b, 8, self.blocks);
        wr_u32(&mut b, 12, self.hash);
        wr_u32(&mut b, 16, self.checksum);
        for i in 0..3 {
            wr_u32(&mut b, 20 + i * 4, self.reserved[i]);
        }
        b
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct XattrEntry {
    pub name_len: u8,
    pub name_index: u8,
    pub value_offs: u16,
    pub value_inum: u32,
    pub value_size: u32,
    pub hash: u32,
    pub name: Vec<u8>,
}
impl XattrEntry {
    pub fn parse(b: &[u8]) -> crate::Result<Self> {
        if b.len() < 16 {
            return Err(crate::DnaError::format("xattr entry too short"));
        }
        let nl = b[0] as usize;
        let end = (16 + nl).min(b.len());
        Ok(XattrEntry {
            name_len: b[0],
            name_index: b[1],
            value_offs: rd_u16(b, 2),
            value_inum: rd_u32(b, 4),
            value_size: rd_u32(b, 8),
            hash: rd_u32(b, 12),
            name: if b.len() > 16 { b[16..end].to_vec() } else { Vec::new() },
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = vec![0u8; 16 + self.name.len()];
        b[0] = self.name_len;
        b[1] = self.name_index;
        wr_u16(&mut b, 2, self.value_offs);
        wr_u32(&mut b, 4, self.value_inum);
        wr_u32(&mut b, 8, self.value_size);
        wr_u32(&mut b, 12, self.hash);
        b[16..].copy_from_slice(&self.name);
        b
    }
    pub fn size(&self) -> usize {
        (16 + self.name.len() + 3) & !3
    }
}

// silence unused helpers kept for future writer
#[allow(dead_code)]
fn _unused(b: &[u8]) -> u64 {
    rd_u64(b, 0)
}
#[allow(dead_code)]
fn _unused_w(b: &mut [u8]) {
    wr_u64(b, 0, 0);
}
