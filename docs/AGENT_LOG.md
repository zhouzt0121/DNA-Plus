# Agent Log

## retry-resize2fs: ext4 shrinking

### Root cause of previous failure
The previous `resize2fs` attempt did not correctly handle images produced by
this project's writer: it truncated/adjusted the superblock without relocating
data, extent-tree blocks, EA blocks, or legacy indirect blocks that lay beyond
the new end, and without recomputing per-group free-block counts, mirrored
backup group descriptors/superblocks, or `inodes_count` when trailing groups
were dropped. Shrinking an image whose tail blocks were still referenced
therefore corrupted file contents (or was refused), and shrinking into a
group's metadata area was not rejected before writing.

### Implementation
- Added `crates/dna-core/src/ext4/resize.rs` (`shrink`/`resize2fs`):
  - `-M` (None): target is one past the highest non-metadata used block,
    extended to cover the metadata end of the highest group holding used
    inodes/data, so trailing empty groups are dropped.
  - Explicit block target: used blocks at/above the target are relocated into
    free blocks below it (checked before any writes; insufficient free space,
    targets cutting retained-group metadata, or used inodes in dropped groups
    are errors and leave the image untouched).
  - Relocation updates, in place on the raw inode bytes (preserving in-inode
    xattrs): extent trees at any depth (including splitting straddling extents
    and promoting a root leaf to depth 1 when a split exceeds 4 entries),
    `file_acl` EA-block pointers, and legacy direct/single/double/triple
    indirect pointers.
  - Afterwards: block bitmaps rebuilt (relocation targets marked used, bits
    at/above the new size padded used), group descriptor free counts and
    superblock `blocks_count`/`free_blocks`/`free_inodes`/`inodes_count`
    recomputed, descriptors and superblocks mirrored to all retained backup
    locations, then the file is truncated.
- CLI `crates/dna-cli/src/cmds/resize2fs.rs`: `dna resize2fs [-M] [-f] [size] <image>`,
  size as block count or K/M/G/T byte suffix. Existing dispatch in
  `main.rs`/`cmds/mod.rs` already routed here.

### Unsupported layouts (explicitly rejected, not claimed handled)
64-bit (META_BG/FLEX_BG/ENCRYPT/EA_INODE/COMPRESSION/INLINE_DATA features,
metadata/GDT checksums, bigalloc), journaled filesystems, non-32-byte group
descriptors, inline-data or EA-inode inodes, fragmented uninitialized extents
beyond the new size, extent leaves that would overflow after splitting, and
any grow operation.

### Verification
New tests in `ext4::resize`:
- `explicit_shrink_moves_tail_data`: hand-built image with file data at block
  20 shrunk to 16 blocks; data relocated below the cut, contents and directory
  verified via `Ext4Reader`, superblock count and file length checked.
- `shrink_below_used_without_free_space_fails_and_preserves`: target cutting
  metadata fails and original contents remain readable.
- `writer_image_shrink_min_and_explicit_then_extract`: image created by this
  project's writer (1 MiB patterned file + nested file) shrunk both explicitly
  and with `-M`, then read back and extracted with `ext4::extract` and compared
  byte-for-byte; superblock free counts checked against group descriptors.
Focused `cargo test ext4::resize` and full `cargo test --workspace` /
`cargo build --workspace` were run for this change.
- 2026-12-12 04:51 retry-resize2fs done in 3 round(s) by bailu-2.9-preview: Implement and verify ext4 shrinking
