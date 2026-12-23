use std::path::{Path, PathBuf};
use std::time::Instant;

fn usage() -> &'static str {
    "用法: dna mksuper <img_dir> [-o <out>] [--size 13421772800] [--group qti_dynamic_partitions] [--parts \"odm product system system_dlkm system_ext vendor vendor_dlkm\"] [--readonly] [--sparse] [--backup]\n"
}

fn fmt_mb(bytes: u64) -> String {
    format!("{:.2} MB", bytes as f64 / 1024.0 / 1024.0)
}

fn fmt_elapsed(secs: f64) -> String {
    if secs >= 60.0 {
        format!("{}分{:.1}秒", (secs / 60.0) as u64, secs % 60.0)
    } else {
        format!("{secs:.1}秒")
    }
}

fn is_sparse_file(path: &Path) -> bool {
    use std::io::Read;
    if let Ok(mut f) = std::fs::File::open(path) {
        let mut magic = [0u8; 4];
        if f.read_exact(&mut magic).is_ok() {
            return u32::from_le_bytes(magic) == 0xED26_FF3A;
        }
    }
    false
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn free_space(path: &Path) -> Option<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    #[repr(C)]
    struct Statvfs {
        f_bsize: u64,
        f_frsize: u64,
        f_blocks: u64,
        f_bfree: u64,
        f_bavail: u64,
        rest: [u64; 16],
    }
    extern "C" {
        fn statvfs(path: *const std::os::raw::c_char, buf: *mut Statvfs) -> std::os::raw::c_int;
    }
    let cpath = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut st = Statvfs {
        f_bsize: 0,
        f_frsize: 0,
        f_blocks: 0,
        f_bfree: 0,
        f_bavail: 0,
        rest: [0; 16],
    };
    let rc = unsafe { statvfs(cpath.as_ptr(), &mut st as *mut Statvfs) };
    if rc != 0 {
        return None;
    }
    let frag = if st.f_frsize != 0 { st.f_frsize } else { st.f_bsize };
    if frag == 0 {
        return None;
    }
    Some(st.f_bavail.saturating_mul(frag))
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn free_space(_path: &Path) -> Option<u64> {
    None
}

fn validate_super_image<F>(out_final: &Path, dispatch: F) -> i32
where
    F: FnOnce(&[String]) -> i32,
{
    let dump_args = vec![
        "lpdump".to_string(),
        out_final.to_string_lossy().into_owned(),
    ];
    let code = dispatch(&dump_args);
    if code != 0 {
        eprintln!(
            "dna mksuper: lpdump 校验失败 (退出码 {code}): {}",
            out_final.display()
        );
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::validate_super_image;
    use std::path::Path;

    #[test]
    fn lpdump_failure_is_surfaced_as_mksuper_failure() {
        let code = validate_super_image(Path::new("super.img"), |args| {
            assert_eq!(args.first().map(String::as_str), Some("lpdump"));
            assert_eq!(args.get(1).map(String::as_str), Some("super.img"));
            7
        });

        assert_eq!(code, 1);
    }

    #[test]
    fn lpdump_success_keeps_mksuper_successful() {
        let code = validate_super_image(Path::new("super.img"), |_| 0);

        assert_eq!(code, 0);
    }
}

pub fn run(args: &[String]) -> i32 {
    let mut img_dir: Option<PathBuf> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut super_size: u64 = 13421772800;
    let mut group = "qti_dynamic_partitions".to_string();
    let mut parts: Vec<String> = vec![
        "odm".into(),
        "product".into(),
        "system".into(),
        "system_dlkm".into(),
        "system_ext".into(),
        "vendor".into(),
        "vendor_dlkm".into(),
    ];
    let mut readonly = false;
    let mut sparse_out = false;
    let mut backup = false;
    let mut no_more_opts = false;

    let mut i = 1usize;
    while i < args.len() {
        let a = &args[i];
        if !no_more_opts && a == "--" {
            no_more_opts = true;
        } else if !no_more_opts && (a == "-h" || a == "--help") {
            eprint!("{}", usage());
            return 0;
        } else if !no_more_opts && (a == "-o" || a == "--output" || a == "--out") {
            i += 1;
            if i >= args.len() {
                eprintln!("dna mksuper: 选项 {a} 缺少参数");
                return 1;
            }
            out_path = Some(PathBuf::from(&args[i]));
        } else if !no_more_opts && a.starts_with("--out=") {
            out_path = Some(PathBuf::from(&a["--out=".len()..]));
        } else if !no_more_opts && a.starts_with("-o") && a.len() > 2 {
            out_path = Some(PathBuf::from(&a[2..]));
        } else if !no_more_opts && a == "--size" {
            i += 1;
            if i >= args.len() {
                eprintln!("dna mksuper: 选项 --size 缺少参数");
                return 1;
            }
            match args[i].parse::<u64>() {
                Ok(v) => super_size = v,
                Err(_) => {
                    eprintln!("dna mksuper: 无效的 --size: {}", args[i]);
                    return 1;
                }
            }
        } else if !no_more_opts && a.starts_with("--size=") {
            match a["--size=".len()..].parse::<u64>() {
                Ok(v) => super_size = v,
                Err(_) => {
                    eprintln!("dna mksuper: 无效的 --size: {a}");
                    return 1;
                }
            }
        } else if !no_more_opts && a == "--group" {
            i += 1;
            if i >= args.len() {
                eprintln!("dna mksuper: 选项 --group 缺少参数");
                return 1;
            }
            group = args[i].clone();
        } else if !no_more_opts && a.starts_with("--group=") {
            group = a["--group=".len()..].to_string();
        } else if !no_more_opts && a == "--parts" {
            i += 1;
            if i >= args.len() {
                eprintln!("dna mksuper: 选项 --parts 缺少参数");
                return 1;
            }
            parts = args[i]
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .collect();
        } else if !no_more_opts && a.starts_with("--parts=") {
            parts = a["--parts=".len()..]
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .collect();
        } else if !no_more_opts && a == "--readonly" {
            readonly = true;
        } else if !no_more_opts && a == "--sparse" {
            sparse_out = true;
        } else if !no_more_opts && a == "--backup" {
            backup = true;
        } else if !no_more_opts && a.starts_with('-') && a.len() > 1 {
            eprintln!("dna mksuper: 未知选项 '{a}'");
            return 1;
        } else if img_dir.is_none() {
            img_dir = Some(PathBuf::from(a));
        } else {
            eprintln!("dna mksuper: 多余的参数 '{a}'");
            return 1;
        }
        i += 1;
    }

    let img_dir = match img_dir {
        Some(p) => p,
        None => {
            eprint!("{}", usage());
            return 1;
        }
    };
    if !img_dir.is_dir() {
        eprintln!("dna mksuper: 目录不存在: {}", img_dir.display());
        return 1;
    }
    if parts.is_empty() {
        eprintln!("dna mksuper: 分区列表为空");
        return 1;
    }

    let start = Instant::now();
    let out_final = out_path.clone().unwrap_or_else(|| img_dir.join("super.img"));
    let out_parent = out_final
        .parent()
        .map(|p| p.to_path_buf())
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("."));
    if let Err(e) = std::fs::create_dir_all(&out_parent) {
        eprintln!("dna mksuper: 无法创建输出目录 {}: {e}", out_parent.display());
        return 1;
    }

    // 查找各分区镜像，sparse 原地转 raw
    let mut found: Vec<(String, PathBuf, u64)> = Vec::new();
    for p in &parts {
        let cand1 = img_dir.join(format!("{p}.img"));
        let cand2 = img_dir.join(format!("{p}_a.img"));
        let path = if cand1.exists() {
            cand1
        } else if cand2.exists() {
            cand2
        } else {
            eprintln!("dna mksuper: 未找到分区镜像: {p}.img 或 {p}_a.img");
            return 1;
        };
        if is_sparse_file(&path) {
            println!("{p}: 检测到 sparse 镜像，转换为 raw");
            let tmp_raw = img_dir.join(format!(".{p}.raw.tmp"));
            let _ = std::fs::remove_file(&tmp_raw);
            if let Err(e) = dna_core::sparse::simg2img(&[path.clone()], &tmp_raw) {
                eprintln!("dna mksuper: {p}: sparse 转 raw 失败: {e}");
                return 1;
            }
            if let Err(e) = std::fs::rename(&tmp_raw, &path) {
                if let Err(e2) = std::fs::copy(&tmp_raw, &path) {
                    eprintln!("dna mksuper: {p}: 替换 raw 镜像失败: {e} / {e2}");
                    let _ = std::fs::remove_file(&tmp_raw);
                    return 1;
                }
                let _ = std::fs::remove_file(&tmp_raw);
            }
        }
        let size = match std::fs::metadata(&path) {
            Ok(m) => m.len(),
            Err(e) => {
                eprintln!("dna mksuper: {p}: 无法读取镜像信息: {e}");
                return 1;
            }
        };
        if size % 4096 != 0 {
            eprintln!("dna mksuper: {p}: 镜像大小 {size} 不是 4096 的倍数");
            return 1;
        }
        println!("{p}: {} ({})", path.display(), fmt_mb(size));
        found.push((p.clone(), path, size));
    }

    let sum: u64 = found.iter().fold(0u64, |acc, (_, _, s)| acc.saturating_add(*s));
    let limit = super_size.saturating_sub(10 * 1024 * 1024);
    let remain = limit.saturating_sub(sum);
    println!("合计: {} ({sum} 字节)", fmt_mb(sum));
    println!("上限: {} ({limit} 字节)", fmt_mb(limit));
    println!("余量: {} ({remain} 字节)", fmt_mb(remain));
    if sum > limit {
        eprintln!("dna mksuper: 分区合计超过上限，合计/上限/余量: {sum}/{limit}/{remain}");
        return 1;
    }

    // 磁盘空间检查
    let need: u64 = if sparse_out {
        sum.saturating_add(128 * 1024 * 1024)
    } else {
        super_size.saturating_add(128 * 1024 * 1024)
    };
    if let Some(free) = free_space(&out_parent) {
        println!("磁盘可用空间: {}，需要: {}", fmt_mb(free), fmt_mb(need));
        if free < need {
            eprintln!(
                "dna mksuper: 磁盘空间不足，需要 {}，可用 {}",
                fmt_mb(need),
                fmt_mb(free)
            );
            return 1;
        }
    }

    let tmp_out = out_parent.join(".super.new.img");
    let _ = std::fs::remove_file(&tmp_out);
    let attrs = if readonly { "readonly" } else { "none" };
    let mut lpmake_args: Vec<String> = vec![
        "lpmake".to_string(),
        "--metadata-size".to_string(),
        "65536".to_string(),
        "--metadata-slots".to_string(),
        "3".to_string(),
        "--super-name".to_string(),
        "super".to_string(),
        "--device".to_string(),
        format!("super:{super_size}"),
        "--group".to_string(),
        format!("{group}_a:{super_size}"),
        "--group".to_string(),
        format!("{group}_b:{super_size}"),
        "--virtual-ab".to_string(),
    ];
    for (p, path, size) in &found {
        lpmake_args.push("--partition".to_string());
        lpmake_args.push(format!("{p}_a:{attrs}:{size}:{group}_a"));
        lpmake_args.push("--image".to_string());
        lpmake_args.push(format!("{p}_a={}", path.display()));
        lpmake_args.push("--partition".to_string());
        lpmake_args.push(format!("{p}_b:{attrs}:0:{group}_b"));
    }
    lpmake_args.push("-o".to_string());
    lpmake_args.push(tmp_out.to_string_lossy().into_owned());

    let code = crate::cmds::dispatch(&lpmake_args);
    if code != 0 || !tmp_out.exists() {
        eprintln!("dna mksuper: lpmake 失败");
        let _ = std::fs::remove_file(&tmp_out);
        return 1;
    }

    // sparse 输出时先转 sparse
    let final_tmp: PathBuf = if sparse_out {
        let sp = out_parent.join(".super.new.sparse.img");
        let _ = std::fs::remove_file(&sp);
        match dna_core::sparse::img2simg(&tmp_out, &sp, 4096, true) {
            Ok(()) => {
                let _ = std::fs::remove_file(&tmp_out);
                sp
            }
            Err(e) => {
                eprintln!("dna mksuper: 转换为 sparse 失败: {e}");
                let _ = std::fs::remove_file(&tmp_out);
                return 1;
            }
        }
    } else {
        tmp_out.clone()
    };

    if backup && out_final.exists() {
        let mut bak = out_final.clone().into_os_string();
        bak.push(".bak");
        let bak_path = PathBuf::from(bak);
        let _ = std::fs::remove_file(&bak_path);
        if let Err(e) = std::fs::rename(&out_final, &bak_path) {
            eprintln!("dna mksuper: 备份旧 super.img 失败: {e}");
            let _ = std::fs::remove_file(&final_tmp);
            return 1;
        }
        println!("已备份旧镜像到 {}", bak_path.display());
    }

    if let Err(e) = std::fs::rename(&final_tmp, &out_final) {
        let _ = std::fs::remove_file(&out_final);
        if let Err(e2) = std::fs::copy(&final_tmp, &out_final) {
            eprintln!("dna mksuper: 移动输出镜像失败: {e} / {e2}");
            let _ = std::fs::remove_file(&final_tmp);
            return 1;
        }
        let _ = std::fs::remove_file(&final_tmp);
    }

    let out_size = std::fs::metadata(&out_final).map(|m| m.len()).unwrap_or(0);
    println!(
        "完成: {} 大小 {}，耗时 {}",
        out_final.display(),
        fmt_mb(out_size),
        fmt_elapsed(start.elapsed().as_secs_f64())
    );

    // raw 结果运行 lpdump
    if !sparse_out {
        println!("--- lpdump ---");
        let code = validate_super_image(&out_final, |args| crate::cmds::dispatch(args));
        if code != 0 {
            return code;
        }
    }

    0
}
