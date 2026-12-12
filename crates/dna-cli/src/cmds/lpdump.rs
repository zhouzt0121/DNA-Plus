use std::io::Read;
use std::path::{Path, PathBuf};

fn usage() -> &'static str {
    "用法: dna lpdump <super.img> [slot]\n"
}

fn is_sparse_file(path: &Path) -> bool {
    if let Ok(mut f) = std::fs::File::open(path) {
        let mut magic = [0u8; 4];
        if f.read_exact(&mut magic).is_ok() {
            return u32::from_le_bytes(magic) == 0xED26_FF3A;
        }
    }
    false
}

fn temp_raw_path() -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "dna_lpdump_{}_{}.img",
        std::process::id(),
        nanos
    ))
}

pub fn run(args: &[String]) -> i32 {
    let mut path: Option<PathBuf> = None;
    let mut slot: u32 = 0;
    for a in &args[1..] {
        if a == "-h" || a == "--help" {
            eprint!("{}", usage());
            return 0;
        } else if path.is_none() {
            path = Some(PathBuf::from(a));
        } else if let Ok(v) = a.parse::<u32>() {
            slot = v;
        } else {
            eprintln!("dna lpdump: 未知参数 '{a}'");
            return 1;
        }
    }
    let path = match path {
        Some(p) => p,
        None => {
            eprint!("{}", usage());
            return 1;
        }
    };
    if !path.exists() {
        eprintln!("dna lpdump: 文件不存在: {}", path.display());
        return 1;
    }

    let mut tmp_raw: Option<PathBuf> = None;
    let open_path: PathBuf = if is_sparse_file(&path) {
        let tmp = temp_raw_path();
        let _ = std::fs::remove_file(&tmp);
        if let Err(e) = dna_core::sparse::simg2img(&[path.clone()], &tmp) {
            eprintln!("dna lpdump: sparse 转 raw 失败: {e}");
            return 1;
        }
        tmp_raw = Some(tmp.clone());
        tmp
    } else {
        path.clone()
    };

    let result = (|| -> Result<String, String> {
        let mut f = std::fs::File::open(&open_path).map_err(|e| e.to_string())?;
        let md = dna_core::lp::read_metadata(&mut f, slot)
            .map_err(|e| e.to_string())?;
        Ok(dna_core::lp::format_dump(&md))
    })();

    if let Some(tmp) = &tmp_raw {
        let _ = std::fs::remove_file(tmp);
    }

    match result {
        Ok(text) => {
            print!("{text}");
            0
        }
        Err(e) => {
            eprintln!("dna lpdump: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn build_super(path: &Path) {
        let geom = dna_core::lp::Geometry {
            metadata_max_size: 65536,
            metadata_slot_count: 3,
            logical_block_size: 4096,
        };
        let md = dna_core::lp::Metadata {
            geometry: geom.clone(),
            major: 10,
            minor: 2,
            header_flags: dna_core::lp::LP_HEADER_FLAG_VIRTUAL_AB_DEVICE,
            partitions: vec![
                dna_core::lp::Partition {
                    name: "system_a".into(),
                    attributes: dna_core::lp::LP_PARTITION_ATTR_READONLY
                        | dna_core::lp::LP_PARTITION_ATTR_SLOT_SUFFIXED,
                    first_extent_index: 0,
                    num_extents: 1,
                    group_index: 0,
                },
                dna_core::lp::Partition {
                    name: "system_b".into(),
                    attributes: dna_core::lp::LP_PARTITION_ATTR_SLOT_SUFFIXED,
                    first_extent_index: 1,
                    num_extents: 1,
                    group_index: 1,
                },
            ],
            extents: vec![
                dna_core::lp::Extent {
                    num_sectors: 2048,
                    target_type: dna_core::lp::LP_EXTENT_LINEAR,
                    target_data: 2048,
                    target_source: 0,
                },
                dna_core::lp::Extent {
                    num_sectors: 1024,
                    target_type: dna_core::lp::LP_EXTENT_LINEAR,
                    target_data: 8192,
                    target_source: 0,
                },
            ],
            groups: vec![
                dna_core::lp::Group {
                    name: "qti_dynamic_partitions_a".into(),
                    flags: dna_core::lp::LP_GROUP_FLAG_SLOT_SUFFIXED,
                    maximum_size: 13421772800,
                },
                dna_core::lp::Group {
                    name: "qti_dynamic_partitions_b".into(),
                    flags: dna_core::lp::LP_GROUP_FLAG_SLOT_SUFFIXED,
                    maximum_size: 13421772800,
                },
            ],
            block_devices: vec![dna_core::lp::BlockDevice {
                first_logical_sector: 2048,
                alignment: 1048576,
                alignment_offset: 0,
                size: 13421772800,
                partition_name: "super".into(),
                flags: dna_core::lp::LP_BLOCK_DEVICE_FLAG_SLOT_SUFFIXED,
            }],
        };
        let geom_bytes = dna_core::lp::serialize_geometry(&geom);
        let ser = dna_core::lp::serialize_metadata(&md).unwrap();
        let max = geom.metadata_max_size as usize;
        let slots = geom.metadata_slot_count as usize;
        let mut f = std::fs::File::create(path).unwrap();
        f.write_all(&vec![0u8; 4096]).unwrap();
        f.write_all(&geom_bytes).unwrap();
        f.write_all(&geom_bytes).unwrap();
        for _ in 0..slots {
            f.write_all(&ser).unwrap();
            f.write_all(&vec![0u8; max - ser.len()]).unwrap();
        }
        for _ in 0..slots {
            f.write_all(&ser).unwrap();
            f.write_all(&vec![0u8; max - ser.len()]).unwrap();
        }
    }

    fn uniq_path(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("dna_lpdump_test_{}_{}_{}", name, std::process::id(), nanos))
    }

    #[test]
    fn lpdump_fields() {
        let path = uniq_path("super.img");
        build_super(&path);
        let mut f = std::fs::File::open(&path).unwrap();
        let md = dna_core::lp::read_metadata(&mut f, 0).unwrap();
        let text = dna_core::lp::format_dump(&md);
        assert!(text.contains("system_a"), "missing partition: {text}");
        assert!(text.contains("system_b"));
        assert!(text.contains("qti_dynamic_partitions_a"));
        assert!(text.contains("qti_dynamic_partitions_b"));
        assert!(text.contains("super"));
        assert!(text.contains("readonly"));
        assert!(text.contains("Virtual AB") || text.contains("virtual"));
        assert!(text.contains("13421772800") || text.contains("12.50 GB") || text.contains("12800"));
        assert_eq!(run(&["lpdump".to_string(), path.to_string_lossy().into_owned()]), 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn lpdump_sparse_input() {
        let raw = uniq_path("super_raw.img");
        let sparse = uniq_path("super_sparse.img");
        build_super(&raw);
        dna_core::sparse::img2simg(&raw, &sparse, 4096, true).unwrap();
        assert!(is_sparse_file(&sparse));
        assert_eq!(run(&["lpdump".to_string(), sparse.to_string_lossy().into_owned()]), 0);
        let _ = std::fs::remove_file(&raw);
        let _ = std::fs::remove_file(&sparse);
    }
}
