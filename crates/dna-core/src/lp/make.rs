use super::{
    serialize_geometry, serialize_metadata, BlockDevice, Extent, Geometry, Group, Metadata,
    Partition, LP_BLOCK_DEVICE_FLAG_SLOT_SUFFIXED, LP_EXTENT_LINEAR,
    LP_GROUP_FLAG_SLOT_SUFFIXED, LP_METADATA_GEOMETRY_SIZE, LP_PARTITION_ATTR_SLOT_SUFFIXED,
    LP_PARTITION_RESERVED_BYTES, SECTOR_SIZE,
};
use crate::error::{DnaError, Result};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct PartitionSpec {
    pub name: String,
    pub attributes: u32,
    pub size: u64,
    pub group: String,
}

#[derive(Debug, Clone)]
pub struct GroupSpec {
    pub name: String,
    pub max_size: u64,
}

#[derive(Debug, Clone)]
pub struct LpMakeOptions {
    pub device_size: u64,
    pub metadata_size: u32,
    pub metadata_slots: u32,
    pub super_name: String,
    pub block_size: u32,
    pub alignment: u32,
    pub alignment_offset: u32,
    pub partitions: Vec<PartitionSpec>,
    pub groups: Vec<GroupSpec>,
    pub images: Vec<(String, PathBuf)>,
    pub output: PathBuf,
    pub sparse: bool,
    pub force_full_image: bool,
    pub auto_slot_suffixing: bool,
    pub virtual_ab: bool,
}

impl Default for LpMakeOptions {
    fn default() -> Self {
        Self {
            device_size: 0,
            metadata_size: 0,
            metadata_slots: 0,
            super_name: "super".to_string(),
            block_size: 4096,
            alignment: 1048576,
            alignment_offset: 0,
            partitions: Vec::new(),
            groups: Vec::new(),
            images: Vec::new(),
            output: PathBuf::new(),
            sparse: false,
            force_full_image: false,
            auto_slot_suffixing: false,
            virtual_ab: false,
        }
    }
}

fn align_up(v: u64, align: u64) -> u64 {
    if align <= 1 { return v; }
    v.div_ceil(align).saturating_mul(align)
}
fn ceil_div(v: u64, d: u64) -> u64 { if d == 0 { v } else { v.div_ceil(d) } }

pub fn build_metadata(opts: &LpMakeOptions) -> Result<Metadata> {
    if opts.metadata_size == 0 || opts.metadata_size % 512 != 0 {
        return Err(DnaError::invalid("metadata size must be a multiple of 512"));
    }
    if opts.metadata_slots == 0 {
        return Err(DnaError::invalid("metadata slots must not be zero"));
    }
    if opts.device_size == 0 {
        return Err(DnaError::invalid("device size must not be zero"));
    }
    let block_size = if opts.block_size == 0 { 4096 } else { opts.block_size };
    let alignment = if opts.alignment == 0 { 1048576 } else { opts.alignment } as u64;
    let alignment_offset = opts.alignment_offset as u64;

    let mut groups: Vec<Group> = vec![Group { name: "default".into(), flags: 0, maximum_size: 0 }];
    for g in &opts.groups {
        if g.name == "default" {
            groups[0].maximum_size = g.max_size;
            continue;
        }
        if groups.iter().any(|x| x.name == g.name) { continue; }
        let flags = if opts.auto_slot_suffixing { LP_GROUP_FLAG_SLOT_SUFFIXED } else { 0 };
        groups.push(Group { name: g.name.clone(), flags, maximum_size: g.max_size });
    }

    let reserved: u64 = LP_PARTITION_RESERVED_BYTES
        + 2 * LP_METADATA_GEOMETRY_SIZE as u64
        + 2 * opts.metadata_slots as u64 * opts.metadata_size as u64;
    let first_aligned_byte: u64 = align_up(reserved.saturating_add(alignment_offset), alignment)
        .saturating_sub(alignment_offset);
    let first_sector: u64 = ceil_div(first_aligned_byte.max(reserved), SECTOR_SIZE);

    let mut extents: Vec<Extent> = Vec::new();
    let mut partitions: Vec<Partition> = Vec::new();
    let mut group_usage: Vec<u64> = vec![0; groups.len()];
    let mut current_sector: u64 = first_sector;

    for spec in &opts.partitions {
        if spec.name.is_empty() || spec.name.len() >= 36 {
            return Err(DnaError::invalid(format!("invalid partition name: {}", spec.name)));
        }
        // find/create group
        let gname = if spec.group.is_empty() { "default".to_string() } else { spec.group.clone() };
        let gidx = if let Some(pos) = groups.iter().position(|g| g.name == gname) {
            pos
        } else {
            let flags = if opts.auto_slot_suffixing && gname != "default" { LP_GROUP_FLAG_SLOT_SUFFIXED } else { 0 };
            groups.push(Group { name: gname.clone(), flags, maximum_size: 0 });
            group_usage.push(0);
            groups.len() - 1
        };
        if group_usage.len() <= gidx { group_usage.resize(gidx + 1, 0); }

        let rounded: u64 = if spec.size == 0 { 0 } else { align_up(spec.size, block_size as u64) };

        let gmax = groups[gidx].maximum_size;
        if gmax != 0 && group_usage[gidx].saturating_add(rounded) > gmax {
            return Err(DnaError::format(format!(
                "Partition {} is part of group {} which does not have enough space free",
                spec.name, gname
            )));
        }
        group_usage[gidx] += rounded;

        let mut attrs = spec.attributes;
        if opts.auto_slot_suffixing {
            attrs |= LP_PARTITION_ATTR_SLOT_SUFFIXED;
        }

        if rounded == 0 {
            partitions.push(Partition {
                name: spec.name.clone(),
                attributes: attrs,
                first_extent_index: extents.len() as u32,
                num_extents: 0,
                group_index: gidx as u32,
            });
            continue;
        }
        let cur_byte = current_sector.saturating_mul(SECTOR_SIZE);
        let aligned_byte = align_up(cur_byte.saturating_add(alignment_offset), alignment)
            .saturating_sub(alignment_offset);
        let start_sector = ceil_div(aligned_byte.max(cur_byte), SECTOR_SIZE);
        let num_sectors = rounded / SECTOR_SIZE;
        let end_byte = start_sector.saturating_add(num_sectors).saturating_mul(SECTOR_SIZE);
        if end_byte > opts.device_size {
            return Err(DnaError::format(format!(
                "Not enough space on device for partition {}",
                spec.name
            )));
        }
        let first_idx = extents.len() as u32;
        extents.push(Extent {
            num_sectors,
            target_type: LP_EXTENT_LINEAR,
            target_data: start_sector,
            target_source: 0,
        });
        current_sector = start_sector + num_sectors;
        partitions.push(Partition {
            name: spec.name.clone(),
            attributes: attrs,
            first_extent_index: first_idx,
            num_extents: 1,
            group_index: gidx as u32,
        });
    }

    let bd_flags = if opts.auto_slot_suffixing { LP_BLOCK_DEVICE_FLAG_SLOT_SUFFIXED } else { 0 };
    let block_devices = vec![BlockDevice {
        first_logical_sector: first_sector,
        alignment: alignment as u32,
        alignment_offset: opts.alignment_offset,
        size: opts.device_size,
        partition_name: opts.super_name.clone(),
        flags: bd_flags,
    }];

    let (minor, header_flags) = if opts.virtual_ab {
        (2u16, super::LP_HEADER_FLAG_VIRTUAL_AB_DEVICE)
    } else {
        (0u16, 0u32)
    };

    Ok(Metadata {
        geometry: Geometry {
            metadata_max_size: opts.metadata_size,
            metadata_slot_count: opts.metadata_slots,
            logical_block_size: block_size,
        },
        major: 10,
        minor,
        header_flags,
        partitions,
        extents,
        groups,
        block_devices,
    })
}

fn write_metadata_region<W: Write>(w: &mut W, md: &Metadata, serialized: &[u8]) -> Result<()> {
    let geom_bytes = serialize_geometry(&md.geometry);
    let max = md.geometry.metadata_max_size as usize;
    let slots = md.geometry.metadata_slot_count as usize;
    w.write_all(&vec![0u8; LP_PARTITION_RESERVED_BYTES as usize])?;
    w.write_all(&geom_bytes)?;
    w.write_all(&geom_bytes)?;
    for _ in 0..slots {
        w.write_all(serialized)?;
        if serialized.len() < max {
            w.write_all(&vec![0u8; max - serialized.len()])?;
        }
    }
    for _ in 0..slots {
        w.write_all(serialized)?;
        if serialized.len() < max {
            w.write_all(&vec![0u8; max - serialized.len()])?;
        }
    }
    Ok(())
}

fn write_full_image(opts: &LpMakeOptions, md: &Metadata, serialized: &[u8], output: &Path) -> Result<()> {
    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut f = File::create(output)?;
    f.set_len(opts.device_size)?;
    f.seek(SeekFrom::Start(0))?;
    write_metadata_region(&mut f, md, serialized)?;

    let pid = std::process::id();
    for (idx, (name, img_path)) in opts.images.iter().enumerate() {
        let part = md.partitions.iter().find(|p| &p.name == name)
            .or_else(|| md.partitions.iter().find(|p| super::unpack::strip_slot_suffix(&p.name) == name.as_str()))
            .ok_or_else(|| DnaError::format(format!("Could not find partition: {name}")))?
            .clone();
        // unsparse if needed
        let (src_path, tmp): (PathBuf, Option<PathBuf>) = if crate::sparse::is_sparse(img_path) {
            let parent = output.parent().unwrap_or(Path::new("."));
            let tmp_path = parent.join(format!(".{}.unsparse-{}-{}", name, pid, idx));
            crate::sparse::simg2img(&[img_path.clone()], &tmp_path)?;
            (tmp_path.clone(), Some(tmp_path))
        } else {
            (img_path.clone(), None)
        };
        let copy_result = (|| -> Result<()> {
            let src_len = std::fs::metadata(&src_path)?.len();
            let part_size = part.size_bytes(md);
            if src_len > part_size {
                return Err(DnaError::format(format!(
                    "Image for partition '{name}' is greater than its size"
                )));
            }
            let mut src = File::open(&src_path)?;
            let mut remaining = src_len;
            let mut logical_offset: u64 = 0;
            let mut buf = vec![0u8; 1024 * 1024];
            for ei in part.first_extent_index..part.first_extent_index.saturating_add(part.num_extents) {
                if remaining == 0 { break; }
                let ext = &md.extents[ei as usize];
                let ext_bytes = ext.num_sectors.saturating_mul(SECTOR_SIZE);
                let take = std::cmp::min(remaining, ext_bytes);
                if ext.target_type == LP_EXTENT_LINEAR {
                    src.seek(SeekFrom::Start(logical_offset))?;
                    f.seek(SeekFrom::Start(ext.target_data.saturating_mul(SECTOR_SIZE)))?;
                    let mut left = take;
                    while left > 0 {
                        let to_read = std::cmp::min(left, buf.len() as u64) as usize;
                        let n = src.read(&mut buf[..to_read])?;
                        if n == 0 { break; }
                        f.write_all(&buf[..n])?;
                        left -= n as u64;
                    }
                } else {
                    // ZERO extent: skip source bytes
                }
                logical_offset += take;
                remaining -= take;
            }
            if remaining > 0 {
                return Err(DnaError::format(format!(
                    "Image for partition '{name}' is greater than its size"
                )));
            }
            Ok(())
        })();
        if let Some(t) = &tmp { let _ = std::fs::remove_file(t); }
        copy_result?;
    }
    f.flush()?;
    Ok(())
}

pub fn lpmake(opts: &LpMakeOptions) -> Result<()> {
    let md = build_metadata(opts)?;
    let serialized = serialize_metadata(&md)?;
    let has_images = !opts.images.is_empty();
    let full = has_images || opts.force_full_image || opts.sparse;

    if opts.sparse {
        let tmp_output = PathBuf::from(format!("{}.tmp", opts.output.display()));
        write_full_image(opts, &md, &serialized, &tmp_output)?;
        let block_size = if opts.block_size == 0 { 4096 } else { opts.block_size };
        let result = crate::sparse::img2simg(&tmp_output, &opts.output, block_size, true);
        let _ = std::fs::remove_file(&tmp_output);
        result?;
        return Ok(());
    }

    if full {
        write_full_image(opts, &md, &serialized, &opts.output)
    } else {
        if let Some(parent) = opts.output.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let mut f = File::create(&opts.output)?;
        write_metadata_region(&mut f, &md, &serialized)?;
        f.flush()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lp::unpack;

    fn write_pattern(path: &Path, len: usize, seed: u8) {
        let mut data = vec![0u8; len];
        for (i, b) in data.iter_mut().enumerate() {
            *b = (i as u32).wrapping_mul(31).wrapping_add(seed as u32) as u8;
        }
        std::fs::write(path, data).unwrap();
    }

    #[test]
    fn full_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let sys_img = dir.path().join("system.img");
        let ven_img = dir.path().join("vendor.img");
        write_pattern(&sys_img, 3 * 1024 * 1024, 1);
        write_pattern(&ven_img, 1024 * 1024 + 123, 7);
        let out = dir.path().join("super.img");
        let opts = LpMakeOptions {
            device_size: 16 * 1024 * 1024,
            metadata_size: 65536,
            metadata_slots: 2,
            super_name: "super".into(),
            block_size: 4096,
            alignment: 1048576,
            alignment_offset: 0,
            partitions: vec![
                PartitionSpec { name: "system".into(), attributes: 0, size: 3 * 1024 * 1024, group: "main".into() },
                PartitionSpec { name: "vendor".into(), attributes: 0, size: 1024 * 1024 + 123, group: "main".into() },
            ],
            groups: vec![GroupSpec { name: "main".into(), max_size: 12 * 1024 * 1024 }],
            images: vec![("system".into(), sys_img.clone()), ("vendor".into(), ven_img.clone())],
            output: out.clone(),
            force_full_image: true,
            ..Default::default()
        };
        lpmake(&opts).unwrap();
        let lst = unpack::list(&out, 0).unwrap();
        assert_eq!(lst.len(), 2);
        assert_eq!(lst[0], ("system".to_string(), 3 * 1024 * 1024));
        assert_eq!(lst[1].1, (1024u64 * 1024 + 123).div_ceil(4096) * 4096);
        let outdir = dir.path().join("out");
        let written = unpack::unpack(&out, &[], &outdir, &[], 0).unwrap();
        assert_eq!(written.len(), 2);
        let sys_data = std::fs::read(outdir.join("system.img")).unwrap();
        let sys_orig = std::fs::read(&sys_img).unwrap();
        assert_eq!(&sys_data[..sys_orig.len()], &sys_orig[..]);
        let ven_data = std::fs::read(outdir.join("vendor.img")).unwrap();
        let ven_orig = std::fs::read(&ven_img).unwrap();
        assert_eq!(&ven_data[..ven_orig.len()], &ven_orig[..]);
        assert!(ven_data[ven_orig.len()..].iter().all(|&b| b == 0));
    }

    #[test]
    fn virtual_ab_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let img = dir.path().join("system_a.img");
        write_pattern(&img, 1024 * 1024, 3);
        let out = dir.path().join("super.img");
        let opts = LpMakeOptions {
            device_size: 16 * 1024 * 1024,
            metadata_size: 65536,
            metadata_slots: 3,
            partitions: vec![
                PartitionSpec { name: "system_a".into(), attributes: 0, size: 1024 * 1024, group: "main_a".into() },
                PartitionSpec { name: "system_b".into(), attributes: 0, size: 0, group: "main_b".into() },
            ],
            groups: vec![
                GroupSpec { name: "main_a".into(), max_size: 0 },
                GroupSpec { name: "main_b".into(), max_size: 0 },
            ],
            images: vec![("system_a".into(), img.clone())],
            output: out.clone(),
            virtual_ab: true,
            auto_slot_suffixing: true,
            ..Default::default()
        };
        lpmake(&opts).unwrap();
        let lst = unpack::list(&out, 0).unwrap();
        // dedup stripped like CLI
        let mut seen = Vec::new();
        for (name, size) in &lst {
            if *size > 0 {
                let s = unpack::strip_slot_suffix(name).to_string();
                if !seen.contains(&s) { seen.push(s); }
            }
        }
        assert_eq!(seen, vec!["system".to_string()]);
        let outdir = dir.path().join("out");
        unpack::unpack(&out, &[], &outdir, &[], 0).unwrap();
        assert!(outdir.join("system.img").exists());
        let data = std::fs::read(outdir.join("system.img")).unwrap();
        assert_eq!(&data[..1024 * 1024], &std::fs::read(&img).unwrap()[..]);
    }

    #[test]
    fn sparse_output_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let img = dir.path().join("system.img");
        write_pattern(&img, 1024 * 1024, 5);
        let out = dir.path().join("super.img");
        let opts = LpMakeOptions {
            device_size: 16 * 1024 * 1024,
            metadata_size: 65536,
            metadata_slots: 2,
            partitions: vec![PartitionSpec { name: "system".into(), attributes: 0, size: 1024 * 1024, group: "main".into() }],
            groups: vec![GroupSpec { name: "main".into(), max_size: 0 }],
            images: vec![("system".into(), img.clone())],
            output: out.clone(),
            sparse: true,
            force_full_image: true,
            ..Default::default()
        };
        lpmake(&opts).unwrap();
        assert!(crate::sparse::is_sparse(&out));
        let lst = unpack::list(&out, 0).unwrap();
        assert_eq!(lst[0].1, 1024 * 1024);
        let outdir = dir.path().join("out");
        unpack::unpack(&out, &[], &outdir, &[], 0).unwrap();
        let data = std::fs::read(outdir.join("system.img")).unwrap();
        assert_eq!(&data[..], &std::fs::read(&img).unwrap()[..]);
    }

    #[test]
    fn partition_too_big() {
        let dir = tempfile::tempdir().unwrap();
        let opts = LpMakeOptions {
            device_size: 2 * 1024 * 1024,
            metadata_size: 65536,
            metadata_slots: 2,
            partitions: vec![PartitionSpec { name: "system".into(), attributes: 0, size: 8 * 1024 * 1024, group: "main".into() }],
            groups: vec![GroupSpec { name: "main".into(), max_size: 0 }],
            output: dir.path().join("super.img"),
            ..Default::default()
        };
        let err = lpmake(&opts).unwrap_err();
        assert!(err.to_string().contains("Not enough space on device for partition system"), "{err}");
    }
}
