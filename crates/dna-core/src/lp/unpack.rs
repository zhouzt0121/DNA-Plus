use super::{Metadata, read_metadata, LP_EXTENT_LINEAR, LP_EXTENT_ZERO, SECTOR_SIZE};
use crate::error::{DnaError, Result};
use rayon::prelude::*;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub fn strip_slot_suffix(name: &str) -> &str {
    if name.len() > 2 && (name.ends_with("_a") || name.ends_with("_b")) {
        &name[..name.len() - 2]
    } else {
        name
    }
}

fn ensure_raw(path: &Path) -> Result<(PathBuf, Option<PathBuf>)> {
    if crate::sparse::is_sparse(path) {
        let pid = std::process::id();
        let parent = path.parent().unwrap_or(Path::new("."));
        let fname = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "super".into());
        let tmp = parent.join(format!(".{fname}.dna-raw-{pid}"));
        crate::sparse::simg2img(&[path.to_path_buf()], &tmp)?;
        Ok((tmp.clone(), Some(tmp)))
    } else {
        Ok((path.to_path_buf(), None))
    }
}

fn cleanup(tmp: &Option<PathBuf>) {
    if let Some(p) = tmp {
        let _ = std::fs::remove_file(p);
    }
}

pub fn list(super_img: &Path, slot: u32) -> Result<Vec<(String, u64)>> {
    let (raw, tmp) = ensure_raw(super_img)?;
    let result = (|| -> Result<Vec<(String, u64)>> {
        let mut f = File::open(&raw)?;
        let md: Metadata = read_metadata(&mut f, slot)?;
        let mut out = Vec::new();
        for p in &md.partitions {
            out.push((p.name.clone(), p.size_bytes(&md)));
        }
        Ok(out)
    })();
    cleanup(&tmp);
    result
}

fn resolve_device_files(
    md: &Metadata,
    raw_super: &Path,
    extra_images: &[PathBuf],
) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut temps: Vec<PathBuf> = Vec::new();
    for (idx, bd) in md.block_devices.iter().enumerate() {
        if idx == 0 {
            paths.push(raw_super.to_path_buf());
            continue;
        }
        // match by file stem == partition_name, else by order
        let mut chosen: Option<PathBuf> = None;
        for cand in extra_images {
            if let Some(stem) = cand.file_stem() {
                if stem.to_string_lossy() == bd.partition_name {
                    chosen = Some(cand.clone());
                    break;
                }
            }
        }
        if chosen.is_none() {
            if let Some(c) = extra_images.get(idx - 1) {
                chosen = Some(c.clone());
            }
        }
        let chosen = chosen.ok_or_else(|| {
            DnaError::format(format!("missing image for block device {}", bd.partition_name))
        })?;
        if crate::sparse::is_sparse(&chosen) {
            let (raw, tmp) = ensure_raw(&chosen)?;
            if let Some(t) = tmp { temps.push(t); }
            paths.push(raw);
        } else {
            paths.push(chosen);
        }
    }
    // If metadata has no block devices but extra images exist, ignore.
    if paths.is_empty() {
        paths.push(raw_super.to_path_buf());
    }
    Ok((paths, temps))
}

fn extract_one(
    md: &Metadata,
    idx: usize,
    device_files: &[PathBuf],
    out_dir: &Path,
) -> Result<String> {
    let part = &md.partitions[idx];
    let stripped = strip_slot_suffix(&part.name).to_string();
    let out_path = out_dir.join(format!("{stripped}.img"));
    let mut dest = File::create(&out_path)?;
    let mut logical_offset: u64 = 0;
    let mut buf = vec![0u8; 1024 * 1024];
    for ei in part.first_extent_index..part.first_extent_index.saturating_add(part.num_extents) {
        let ext = match md.extents.get(ei as usize) {
            Some(e) => e.clone(),
            None => continue,
        };
        let bytes = ext.num_sectors.saturating_mul(SECTOR_SIZE);
        if ext.target_type == LP_EXTENT_LINEAR {
            let src_path = device_files.get(ext.target_source as usize)
                .ok_or_else(|| DnaError::format(format!("invalid block device index {}", ext.target_source)))?;
            let mut src = File::open(src_path)?;
            src.seek(SeekFrom::Start(ext.target_data.saturating_mul(SECTOR_SIZE)))?;
            dest.seek(SeekFrom::Start(logical_offset))?;
            let mut remaining = bytes;
            while remaining > 0 {
                let to_read = std::cmp::min(remaining, buf.len() as u64) as usize;
                let n = src.read(&mut buf[..to_read])?;
                if n == 0 { break; }
                dest.write_all(&buf[..n])?;
                remaining -= n as u64;
            }
            logical_offset += bytes;
        } else if ext.target_type == LP_EXTENT_ZERO {
            logical_offset += bytes;
        } else {
            return Err(DnaError::unsupported(format!("unknown extent type {}", ext.target_type)));
        }
    }
    dest.set_len(logical_offset)?;
    dest.flush()?;
    Ok(stripped)
}

pub fn unpack(
    super_img: &Path,
    extra_images: &[PathBuf],
    out_dir: &Path,
    partitions: &[String],
    slot: u32,
) -> Result<Vec<String>> {
    let (raw, tmp) = ensure_raw(super_img)?;
    let result = (|| -> Result<Vec<String>> {
        let mut f = File::open(&raw)?;
        let md = read_metadata(&mut f, slot)?;
        drop(f);
        let (device_files, extra_temps) = resolve_device_files(&md, &raw, extra_images)?;
        let extract_result = (|| -> Result<Vec<String>> {
            std::fs::create_dir_all(out_dir)?;
            // selection
            let mut selected: Vec<usize> = Vec::new();
            let mut missing: Vec<String> = Vec::new();
            if partitions.is_empty() {
                for (i, p) in md.partitions.iter().enumerate() {
                    if p.size_bytes(&md) > 0 {
                        selected.push(i);
                    }
                }
            } else {
                for req in partitions {
                    let mut found_any = false;
                    // exact match first
                    let exact: Vec<usize> = md.partitions.iter().enumerate()
                        .filter(|(_, p)| &p.name == req).map(|(i, _)| i).collect();
                    if !exact.is_empty() {
                        for i in exact {
                            found_any = true;
                            if md.partitions[i].size_bytes(&md) > 0 && !selected.contains(&i) {
                                selected.push(i);
                            } else if md.partitions[i].size_bytes(&md) == 0 {
                                found_any = true;
                            }
                        }
                    } else {
                        // stripped match
                        for (i, p) in md.partitions.iter().enumerate() {
                            if strip_slot_suffix(&p.name) == req.as_str() {
                                found_any = true;
                                if p.size_bytes(&md) > 0 && !selected.contains(&i) {
                                    selected.push(i);
                                }
                            }
                        }
                    }
                    if !found_any {
                        missing.push(req.clone());
                    }
                }
            }
            let written: Vec<String> = selected.par_iter()
                .map(|&i| extract_one(&md, i, &device_files, out_dir))
                .collect::<Result<Vec<String>>>()?;
            if !missing.is_empty() {
                return Err(DnaError::format(format!("Could not find partition: {}", missing.join(", "))));
            }
            Ok(written)
        })();
        for t in &extra_temps { let _ = std::fs::remove_file(t); }
        extract_result
    })();
    cleanup(&tmp);
    result
}
