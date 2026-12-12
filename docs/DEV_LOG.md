
- 2026-12-12 (Hark, hotfix): erofs reader `xattr_ibody_size` was icount*4; correct is 12 + (icount-1)*4. Real Android images (selinux xattrs on every inode) extracted as empty / bogus nids. Fixed reader + synthetic test image; verified on mkfs.erofs -zlz4hc image with xattrs.
