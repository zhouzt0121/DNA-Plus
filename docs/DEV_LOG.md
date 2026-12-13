
- 2026-12-12 (Hark, hotfix): erofs reader `xattr_ibody_size` was icount*4; correct is 12 + (icount-1)*4. Real Android images (selinux xattrs on every inode) extracted as empty / bogus nids. Fixed reader + synthetic test image; verified on mkfs.erofs -zlz4hc image with xattrs.
- 2026-12-13 Hark hotfix in core (erofs/mod.rs, reader.rs): erofs_xattr_entry byte order was swapped (name_index/name_len) in reader and writer; file_contexts extracted empty. Verified on a real vendor.img (3901 lines).
- 2026-12-13 Hark hotfix in core (erofs/zcompress.rs): big-pcluster files wrote first NONHEAD without CBLKCNT when the pcluster was 1 block, so 31 of ~3900 vendor files came back truncated/unlabelled. Verified byte-identical on those files.
