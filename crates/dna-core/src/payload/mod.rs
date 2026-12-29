//! OTA payload dumper (full OTAs only).

pub mod proto;
pub mod source;

use std::fs::{File, OpenOptions};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use rayon::prelude::*;
use sha2::{Digest, Sha256};

use crate::{DnaError, Result};

/// Sentinel `start_block` value marking a sparse hole in dst_extents.
const SPARSE_HOLE: u64 = u64::MAX;

#[derive(Debug, Clone)]
pub struct PartitionInfo {
    pub name: String,
    pub size: u64,
    pub ops: usize,
}

#[derive(Debug, Clone)]
pub struct PayloadInfo {
    pub version: u64,
    pub block_size: u32,
    pub partitions: Vec<PartitionInfo>,
}

#[derive(Debug, Clone)]
pub struct ExtractOptions {
    pub out_dir: PathBuf,
    pub partitions: Vec<String>,
    pub threads: usize,
    pub verify: bool,
}

pub type ProgressFn<'a> = &'a (dyn Fn(&str, u64, u64) + Sync);

#[derive(Debug, Clone)]
struct Job {
    part_idx: usize,
    op_idx: usize,
    op_type: u32,
    data_offset: u64,
    data_length: u64,
    dst_extents: Vec<(u64, u64)>,
    data_sha256_hash: Vec<u8>,
}

fn is_supported(op_type: u32) -> bool {
    matches!(
        op_type,
        proto::REPLACE
            | proto::REPLACE_BZ
            | proto::REPLACE_XZ
            | proto::REPLACE_ZSTD
            | proto::ZERO
            | proto::DISCARD
    )
}

pub fn open_info(path: &Path) -> Result<PayloadInfo> {
    let src = source::open(path)?;
    let manifest = proto::parse_manifest(&src.manifest)?;
    let partitions = manifest
        .partitions
        .iter()
        .map(|p| PartitionInfo {
            name: p.partition_name.clone(),
            size: p.new_partition_info.as_ref().map(|i| i.size).unwrap_or(0),
            ops: p.operations.len(),
        })
        .collect();
    Ok(PayloadInfo {
        version: src.header.version,
        block_size: manifest.block_size,
        partitions,
    })
}

pub fn extract(path: &Path, opts: &ExtractOptions, progress: Option<ProgressFn<'_>>) -> Result<()> {
    extract_names(path, opts, progress).map(|_| ())
}

pub fn extract_names(
    path: &Path,
    opts: &ExtractOptions,
    progress: Option<ProgressFn<'_>>,
) -> Result<Vec<String>> {
    let src = source::open(path)?;
    let manifest = proto::parse_manifest(&src.manifest)?;
    let block_size = manifest.block_size as u64;
    if block_size == 0 {
        return Err(DnaError::format("payload: block_size is 0"));
    }

    // Validate requested names before any work.
    if !opts.partitions.is_empty() {
        let unknown: Vec<&str> = opts
            .partitions
            .iter()
            .filter(|want| !manifest.partitions.iter().any(|p| &p.partition_name == *want))
            .map(|s| s.as_str())
            .collect();
        if !unknown.is_empty() {
            return Err(DnaError::invalid(format!(
                "unknown partitions: {}",
                unknown.join(",")
            )));
        }
    }

    let selected: Vec<&proto::PartitionUpdate> = manifest
        .partitions
        .iter()
        .filter(|p| opts.partitions.is_empty() || opts.partitions.iter().any(|w| w == &p.partition_name))
        .collect();

    // Validate ops before any work.
    for part in &selected {
        for op in &part.operations {
            if !is_supported(op.op_type) {
                return Err(DnaError::unsupported(format!(
                    "unsupported operation {} in partition {}: incremental OTA requires the source images (not supported)",
                    proto::op_name(op.op_type),
                    part.partition_name
                )));
            }
        }
    }

    std::fs::create_dir_all(&opts.out_dir)?;

    let mut names: Vec<String> = Vec::with_capacity(selected.len());
    let mut files: Vec<Arc<File>> = Vec::with_capacity(selected.len());
    let mut counters: Vec<Arc<AtomicU64>> = Vec::with_capacity(selected.len());
    let mut totals: Vec<u64> = Vec::with_capacity(selected.len());
    let mut hashes: Vec<Vec<u8>> = Vec::with_capacity(selected.len());
    let mut jobs: Vec<Job> = Vec::new();

    for (idx, part) in selected.iter().enumerate() {
        let size_from_info = part.new_partition_info.as_ref().map(|i| i.size).unwrap_or(0);
        let size = if size_from_info != 0 {
            size_from_info
        } else {
            let mut max_end: u64 = 0;
            for op in &part.operations {
                for e in &op.dst_extents {
                    if e.start_block != SPARSE_HOLE {
                        max_end = max_end.max(e.start_block.saturating_add(e.num_blocks));
                    }
                }
            }
            max_end.saturating_mul(block_size)
        };
        let out_path = opts.out_dir.join(format!("{}.img", part.partition_name));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&out_path)?;
        file.set_len(size)?;
        names.push(part.partition_name.clone());
        files.push(Arc::new(file));
        counters.push(Arc::new(AtomicU64::new(0)));
        totals.push(part.operations.len() as u64);
        hashes.push(
            part.new_partition_info
                .as_ref()
                .map(|i| i.hash.clone())
                .unwrap_or_default(),
        );
        for (op_idx, op) in part.operations.iter().enumerate() {
            jobs.push(Job {
                part_idx: idx,
                op_idx,
                op_type: op.op_type,
                data_offset: op.data_offset,
                data_length: op.data_length,
                dst_extents: op.dst_extents.iter().map(|e| (e.start_block, e.num_blocks)).collect(),
                data_sha256_hash: op.data_sha256_hash.clone(),
            });
        }
    }

    let src_file = Arc::new(src.file);
    let data_begin = src.data_begin;
    let threads = if opts.threads == 0 {
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
    } else {
        opts.threads
    };

    let run = |jobs: &[Job]| -> Result<()> {
        jobs.par_iter().try_for_each(|job| -> Result<()> {
            let part_name = &names[job.part_idx];
            let file = &files[job.part_idx];

            let mut blob: Vec<u8> = Vec::new();
            if job.data_length > 0 {
                blob.resize(job.data_length as usize, 0);
                source::read_exact_at(
                    &src_file,
                    &mut blob,
                    data_begin.saturating_add(job.data_offset),
                )?;
            }
            if !job.data_sha256_hash.is_empty() {
                let actual = Sha256::digest(&blob);
                if actual.as_slice() != job.data_sha256_hash.as_slice() {
                    return Err(DnaError::format(format!(
                        "{}: operation #{} data hash mismatch",
                        part_name, job.op_idx
                    )));
                }
            }

            let total_extent_bytes: u64 = job
                .dst_extents
                .iter()
                .map(|&(_, n)| n.saturating_mul(block_size))
                .sum();
            let decoded: Vec<u8> = if job.op_type == proto::ZERO || job.op_type == proto::DISCARD {
                vec![0u8; total_extent_bytes as usize]
            } else if job.op_type == proto::REPLACE {
                blob
            } else if job.op_type == proto::REPLACE_BZ {
                let mut d = Vec::new();
                bzip2::read::MultiBzDecoder::new(&blob[..]).read_to_end(&mut d)?;
                d
            } else if job.op_type == proto::REPLACE_XZ {
                let mut d = Vec::new();
                lzma_rust2::XzReader::new(&blob[..], true).read_to_end(&mut d)?;
                d
            } else if job.op_type == proto::REPLACE_ZSTD {
                let mut d = Vec::new();
                ruzstd::decoding::StreamingDecoder::new(&blob[..])
                    .map_err(|e| DnaError::format(format!("zstd frame error: {}", e)))?
                    .read_to_end(&mut d)?;
                d
            } else {
                return Err(DnaError::unsupported(format!(
                    "unsupported operation {} in partition {}: incremental OTA requires the source images (not supported)",
                    proto::op_name(job.op_type),
                    part_name
                )));
            };

            if (decoded.len() as u64) < total_extent_bytes {
                return Err(DnaError::format(format!(
                    "{}: operation #{} decoded data shorter than dst_extents ({} < {})",
                    part_name,
                    job.op_idx,
                    decoded.len(),
                    total_extent_bytes
                )));
            }
            if (decoded.len() as u64) > total_extent_bytes {
                return Err(DnaError::format(format!(
                    "{}: operation #{} decoded data exceeds dst_extents ({} > {})",
                    part_name,
                    job.op_idx,
                    decoded.len(),
                    total_extent_bytes
                )));
            }

            let mut cursor: usize = 0;
            for &(start_block, num_blocks) in &job.dst_extents {
                let len = (num_blocks.saturating_mul(block_size)) as usize;
                if start_block != SPARSE_HOLE {
                    let off = start_block.saturating_mul(block_size);
                    source::write_all_at(file, &decoded[cursor..cursor + len], off)?;
                }
                cursor += len;
            }

            let done = counters[job.part_idx].fetch_add(1, Ordering::SeqCst) + 1;
            if let Some(cb) = progress {
                cb(part_name, done, totals[job.part_idx]);
            }
            Ok(())
        })
    };

    if threads <= 1 {
        run(&jobs)?;
    } else {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .map_err(|e| DnaError::other(format!("thread pool build failed: {}", e)))?;
        pool.install(|| run(&jobs))?;
    }

    if opts.verify {
        for (idx, hash) in hashes.iter().enumerate() {
            if hash.is_empty() {
                continue;
            }
            let mut f = File::open(opts.out_dir.join(format!("{}.img", names[idx])))?;
            let mut hasher = Sha256::new();
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let n = f.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            if hasher.finalize().as_slice() != hash.as_slice() {
                return Err(DnaError::format(format!(
                    "{}: partition hash mismatch",
                    names[idx]
                )));
            }
        }
    }

    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    const BS: usize = 4096;

    fn xz_compress(data: &[u8]) -> Vec<u8> {
        let mut w = lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(6))
            .unwrap();
        w.write_all(data).unwrap();
        w.finish().unwrap()
    }

    fn bz_compress(data: &[u8]) -> Vec<u8> {
        let mut w = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::best());
        w.write_all(data).unwrap();
        w.finish().unwrap()
    }

    fn hash_of(data: &[u8]) -> Vec<u8> {
        Sha256::digest(data).to_vec()
    }

    fn expected_boot() -> Vec<u8> {
        let mut v = Vec::new();
        v.extend(vec![0xAAu8; BS]);
        v.extend(vec![0x11u8; BS]);
        v.extend(vec![0x22u8; BS]);
        v
    }

    fn expected_vendor() -> Vec<u8> {
        let mut v = Vec::new();
        v.extend(vec![0x33u8; BS]); // BZ block 0
        v.extend(vec![0x44u8; BS]); // ZSTD part 1 -> block 1
        v.extend(vec![0u8; BS]); // gap block 2
        v.extend(vec![0x55u8; BS]); // ZSTD part 2 -> block 3
        v.extend(vec![0u8; BS]); // ZERO block 4
        v
    }

    fn write_payload(path: &Path, bad_hash: bool, source_copy: bool) {
        let boot_replace = vec![0xAAu8; BS];
        let boot_xz_raw = {
            let mut v = vec![0x11u8; BS];
            v.extend(vec![0x22u8; BS]);
            v
        };
        let boot_xz = xz_compress(&boot_xz_raw);
        let vendor_bz_raw = vec![0x33u8; BS];
        let vendor_bz = bz_compress(&vendor_bz_raw);
        let vendor_zstd_raw = {
            let mut v = vec![0x44u8; BS];
            v.extend(vec![0x55u8; BS]);
            v
        };
        let vendor_zstd = crate::zstdcmd::compress_bytes(&vendor_zstd_raw, 3);

        let mut blobs: Vec<u8> = Vec::new();
        let next = |blobs: &mut Vec<u8>, data: &[u8]| -> (u64, u64) {
            let off = blobs.len() as u64;
            blobs.extend_from_slice(data);
            (off, data.len() as u64)
        };

        let (bo0, bl0) = next(&mut blobs, &boot_replace);
        let (bo1, bl1) = next(&mut blobs, &boot_xz);
        let (vo0, vl0) = next(&mut blobs, &vendor_bz);
        let (vo1, vl1) = next(&mut blobs, &vendor_zstd);

        let bz_hash = if bad_hash {
            vec![0u8; 32]
        } else {
            hash_of(&vendor_bz)
        };

        let first_op_type = if source_copy { 2 } else { proto::REPLACE };

        let boot = proto::PartitionUpdate {
            partition_name: "boot".to_string(),
            new_partition_info: Some(proto::PartitionInfo {
                size: (3 * BS) as u64,
                hash: hash_of(&expected_boot()),
            }),
            operations: vec![
                proto::InstallOperation {
                    op_type: first_op_type,
                    data_offset: bo0,
                    data_length: bl0,
                    dst_extents: vec![proto::Extent { start_block: 0, num_blocks: 1 }],
                    ..Default::default()
                },
                proto::InstallOperation {
                    op_type: proto::REPLACE_XZ,
                    data_offset: bo1,
                    data_length: bl1,
                    dst_extents: vec![proto::Extent { start_block: 1, num_blocks: 2 }],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let vendor = proto::PartitionUpdate {
            partition_name: "vendor".to_string(),
            new_partition_info: Some(proto::PartitionInfo {
                size: (5 * BS) as u64,
                hash: hash_of(&expected_vendor()),
            }),
            operations: vec![
                proto::InstallOperation {
                    op_type: proto::REPLACE_BZ,
                    data_offset: vo0,
                    data_length: vl0,
                    dst_extents: vec![proto::Extent { start_block: 0, num_blocks: 1 }],
                    data_sha256_hash: bz_hash,
                    ..Default::default()
                },
                proto::InstallOperation {
                    op_type: proto::REPLACE_ZSTD,
                    data_offset: vo1,
                    data_length: vl1,
                    dst_extents: vec![
                        proto::Extent { start_block: 1, num_blocks: 1 },
                        proto::Extent { start_block: 3, num_blocks: 1 },
                    ],
                    ..Default::default()
                },
                proto::InstallOperation {
                    op_type: proto::ZERO,
                    dst_extents: vec![proto::Extent { start_block: 4, num_blocks: 1 }],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let manifest = proto::Manifest {
            block_size: BS as u32,
            partitions: vec![boot, vendor],
            ..Default::default()
        };
        let manifest_bytes = proto::encode::encode_manifest(&manifest);

        // Header is exactly 24 bytes: b"CrAU" + version u64 BE +
        // manifest_size u64 BE + metadata_signature_size u32 BE,
        // immediately followed by the manifest, then (signature_size
        // bytes of metadata signature, here 0) the data blob. Op
        // data_offset values above are relative to the start of that
        // blob. The previous builder inserted a spurious 8-byte
        // `32u64` between the signature size and the manifest, so the
        // parser read eight zero bytes as the start of the manifest
        // ("invalid field number 0 at offset 0").
        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(b"CrAU");
        out.extend_from_slice(&2u64.to_be_bytes());
        out.extend_from_slice(&(manifest_bytes.len() as u64).to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&manifest_bytes);
        out.extend_from_slice(&blobs);
        std::fs::write(path, out).unwrap();
    }

    fn opts(dir: &Path) -> ExtractOptions {
        ExtractOptions {
            out_dir: dir.to_path_buf(),
            partitions: Vec::new(),
            threads: 2,
            verify: true,
        }
    }

    #[test]
    fn open_info_lists_both() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("payload.bin");
        write_payload(&p, false, false);
        let info = open_info(&p).unwrap();
        assert_eq!(info.version, 2);
        assert_eq!(info.block_size, BS as u32);
        assert_eq!(info.partitions.len(), 2);
        assert_eq!(info.partitions[0].name, "boot");
        assert_eq!(info.partitions[0].size, (3 * BS) as u64);
        assert_eq!(info.partitions[0].ops, 2);
        assert_eq!(info.partitions[1].name, "vendor");
        assert_eq!(info.partitions[1].size, (5 * BS) as u64);
        assert_eq!(info.partitions[1].ops, 3);
    }

    #[test]
    fn extract_all_compares_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("payload.bin");
        write_payload(&p, false, false);
        let out = dir.path().join("out");
        let mut o = opts(&out);
        o.partitions = Vec::new();
        let names = extract_names(&p, &o, None).unwrap();
        assert_eq!(names, vec!["boot".to_string(), "vendor".to_string()]);
        assert_eq!(std::fs::read(out.join("boot.img")).unwrap(), expected_boot());
        assert_eq!(std::fs::read(out.join("vendor.img")).unwrap(), expected_vendor());
    }

    #[test]
    fn extract_selective_vendor() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("payload.bin");
        write_payload(&p, false, false);
        let out = dir.path().join("out");
        let mut o = opts(&out);
        o.partitions = vec!["vendor".to_string()];
        extract(&p, &o, None).unwrap();
        assert_eq!(std::fs::read(out.join("vendor.img")).unwrap(), expected_vendor());
        assert!(!out.join("boot.img").exists());
    }

    #[test]
    fn op_data_hash_mismatch_errors() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("payload.bin");
        write_payload(&p, true, false);
        let out = dir.path().join("out");
        let err = extract(&p, &opts(&out), None).unwrap_err();
        assert!(err.to_string().contains("data hash mismatch"), "{}", err);
    }

    #[test]
    fn source_copy_unsupported() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("payload.bin");
        write_payload(&p, false, true);
        let out = dir.path().join("out");
        let err = extract(&p, &opts(&out), None).unwrap_err();
        assert!(err.to_string().contains("unsupported operation"), "{}", err);
        assert!(err.to_string().contains("boot"), "{}", err);
    }

    #[test]
    fn unknown_partition_errors() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("payload.bin");
        write_payload(&p, false, false);
        let out = dir.path().join("out");
        let mut o = opts(&out);
        o.partitions = vec!["nope".to_string()];
        let err = extract(&p, &o, None).unwrap_err();
        assert!(err.to_string().contains("nope"), "{}", err);
    }
}
