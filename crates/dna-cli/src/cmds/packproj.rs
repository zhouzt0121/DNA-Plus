use std::path::{Path, PathBuf};
use std::time::Instant;

fn usage() -> &'static str {
    "用法: dna packproj <proj_dir> [--out <dir>] [-z lz4hc,9] [-C 65536] [-T 1230768000] [--no-backup] [part...]\n"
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

fn count_entries(dir: &Path) -> u64 {
    let mut total: u64 = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                total += 1;
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                }
            }
        }
    }
    total
}

fn base_name(name: &str) -> &str {
    if let Some(b) = name.strip_suffix("_a") {
        b
    } else if let Some(b) = name.strip_suffix("_b") {
        b
    } else {
        name
    }
}

fn parse_info_size(info: &Path) -> Option<u64> {
    let text = std::fs::read_to_string(info).ok()?;
    for line in text.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("size=") {
            let digits: String = v.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = digits.parse::<u64>() {
                return Some(n);
            }
        }
    }
    None
}

fn filter_file_contexts(src: &Path, dst: &Path) -> std::io::Result<u64> {
    let data = std::fs::read(src)?;
    let mut kept: Vec<&[u8]> = Vec::new();
    let mut dropped: u64 = 0;
    let mut had_trailing_nl = false;
    if !data.is_empty() {
        let mut lines: Vec<&[u8]> = data.split(|&b| b == b'\n').collect();
        if data.ends_with(b"\n") {
            had_trailing_nl = true;
            lines.pop();
        }
        for line in lines {
            if line.iter().any(|&b| b >= 0x80) {
                dropped += 1;
            } else {
                kept.push(line);
            }
        }
    }
    let mut out: Vec<u8> = Vec::new();
    for (i, line) in kept.iter().enumerate() {
        if i > 0 {
            out.push(b'\n');
        }
        out.extend_from_slice(line);
    }
    if had_trailing_nl && !out.is_empty() {
        out.push(b'\n');
    }
    std::fs::write(dst, out)?;
    Ok(dropped)
}

pub fn run(args: &[String]) -> i32 {
    let mut proj_dir: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut comp = "lz4hc,9".to_string();
    let mut cluster = "65536".to_string();
    let mut timestamp = "1230768000".to_string();
    let mut no_backup = false;
    let mut parts: Vec<String> = Vec::new();
    let mut no_more_opts = false;

    let mut i = 1usize;
    while i < args.len() {
        let a = &args[i];
        if !no_more_opts && a == "--" {
            no_more_opts = true;
        } else if !no_more_opts && (a == "-h" || a == "--help") {
            eprint!("{}", usage());
            return 0;
        } else if !no_more_opts && a == "--no-backup" {
            no_backup = true;
        } else if !no_more_opts && (a == "--out" || a == "-o") {
            i += 1;
            if i >= args.len() {
                eprintln!("dna packproj: 选项 {a} 缺少参数");
                return 1;
            }
            out_dir = Some(PathBuf::from(&args[i]));
        } else if !no_more_opts && a.starts_with("--out=") {
            out_dir = Some(PathBuf::from(&a["--out=".len()..]));
        } else if !no_more_opts && a == "-z" {
            i += 1;
            if i >= args.len() {
                eprintln!("dna packproj: 选项 -z 缺少参数");
                return 1;
            }
            comp = args[i].clone();
        } else if !no_more_opts && a.starts_with("-z") && a.len() > 2 {
            comp = a[2..].to_string();
        } else if !no_more_opts && a == "-C" {
            i += 1;
            if i >= args.len() {
                eprintln!("dna packproj: 选项 -C 缺少参数");
                return 1;
            }
            cluster = args[i].clone();
        } else if !no_more_opts && a.starts_with("-C") && a.len() > 2 {
            cluster = a[2..].to_string();
        } else if !no_more_opts && a == "-T" {
            i += 1;
            if i >= args.len() {
                eprintln!("dna packproj: 选项 -T 缺少参数");
                return 1;
            }
            timestamp = args[i].clone();
        } else if !no_more_opts && a.starts_with("-T") && a.len() > 2 {
            timestamp = a[2..].to_string();
        } else if !no_more_opts && a.starts_with('-') && a.len() > 1 && proj_dir.is_some() {
            eprintln!("dna packproj: 未知选项 '{a}'");
            return 1;
        } else if proj_dir.is_none() {
            proj_dir = Some(PathBuf::from(a));
        } else {
            parts.push(a.clone());
        }
        i += 1;
    }

    let proj_dir = match proj_dir {
        Some(p) => p,
        None => {
            eprint!("{}", usage());
            return 1;
        }
    };
    if !proj_dir.is_dir() {
        eprintln!("dna packproj: 目录不存在: {}", proj_dir.display());
        return 1;
    }
    let out_dir = out_dir.unwrap_or_else(|| proj_dir.clone());
    if let Err(e) = std::fs::create_dir_all(&out_dir) {
        eprintln!("dna packproj: 无法创建输出目录 {}: {e}", out_dir.display());
        return 1;
    }

    let config_dir = proj_dir.join("config");
    let mut names: Vec<String> = Vec::new();
    let mut failed: Vec<String> = Vec::new();

    if parts.is_empty() {
        if let Ok(rd) = std::fs::read_dir(&config_dir) {
            let mut found: Vec<String> = Vec::new();
            for e in rd.flatten() {
                let fname = e.file_name().to_string_lossy().into_owned();
                if let Some(name) = fname.strip_suffix("_fs_config") {
                    if proj_dir.join(name).is_dir() {
                        found.push(name.to_string());
                    }
                }
            }
            found.sort();
            names = found;
        }
        if names.is_empty() {
            eprintln!("dna packproj: 在 {} 中未找到可打包的分区", config_dir.display());
            return 1;
        }
    } else {
        for p in &parts {
            let mut chosen: Option<String> = None;
            if config_dir.join(format!("{p}_fs_config")).exists() && proj_dir.join(p).is_dir() {
                chosen = Some(p.clone());
            } else {
                let pa = format!("{p}_a");
                if config_dir.join(format!("{pa}_fs_config")).exists() && proj_dir.join(&pa).is_dir() {
                    chosen = Some(pa);
                } else if proj_dir.join(p).is_dir() {
                    chosen = Some(p.clone());
                }
            }
            match chosen {
                Some(n) => {
                    if !names.contains(&n) {
                        names.push(n);
                    }
                }
                None => {
                    eprintln!("dna packproj: 未找到分区 '{p}'");
                    failed.push(p.clone());
                }
            }
        }
    }

    let mut succeeded: Vec<String> = Vec::new();
    let total_start = Instant::now();

    for name in &names {
        println!("==> 打包 {name}");
        let part_start = Instant::now();
        let src_dir = proj_dir.join(name);
        let fs_config = config_dir.join(format!("{name}_fs_config"));
        let file_contexts_src = config_dir.join(format!("{name}_file_contexts"));
        let info_path = config_dir.join(format!("{name}_info"));
        let target = out_dir.join(format!("{name}.img"));
        let backup = out_dir.join(format!("{name}.img.bak"));
        let tmp_out = out_dir.join(format!(".{name}.new.img"));

        // 挂载点判断
        let mount_point: String = {
            let text = std::fs::read_to_string(&fs_config).unwrap_or_default();
            let has_name = text.lines().any(|l| l.starts_with(&format!("{name}/")));
            let base = base_name(name);
            let has_base = base != name
                && text.lines().any(|l| l.starts_with(&format!("{base}/")));
            if !has_name && has_base {
                base.to_string()
            } else {
                name.clone()
            }
        };

        // 旧大小：先记录现有 .img，之后优先 .bak，否则 _info 的 size=
        let pre_existing_size = std::fs::metadata(&target).ok().map(|m| m.len());

        // 过滤 file_contexts 中的非 ASCII 行
        let filtered_fc: Option<PathBuf> = if file_contexts_src.exists() {
            let dst = out_dir.join(format!(".{name}.file_contexts.tmp"));
            match filter_file_contexts(&file_contexts_src, &dst) {
                Ok(dropped) => {
                    println!("{name}: file_contexts 过滤掉 {dropped} 行非 ASCII 内容");
                    Some(dst)
                }
                Err(e) => {
                    eprintln!("dna packproj: {name}: 处理 file_contexts 失败: {e}");
                    None
                }
            }
        } else {
            None
        };

        let total_entries = count_entries(&src_dir);
        println!("{name}: 共 {total_entries} 项，挂载点 {mount_point}");

        let _ = std::fs::remove_file(&tmp_out);
        let tmp_str = tmp_out.to_string_lossy().into_owned();
        let src_str = src_dir.to_string_lossy().into_owned();

        let mut build_args: Vec<String> = vec![
            "mkerofs".to_string(),
            src_str.clone(),
            tmp_str.clone(),
            "-z".to_string(),
            comp.clone(),
            "-C".to_string(),
            cluster.clone(),
            "-T".to_string(),
            timestamp.clone(),
            "--mount-point".to_string(),
            mount_point.clone(),
        ];
        if fs_config.exists() {
            build_args.push("--fs-config".to_string());
            build_args.push(fs_config.to_string_lossy().into_owned());
        }
        if let Some(fc) = &filtered_fc {
            build_args.push("--file-contexts".to_string());
            build_args.push(fc.to_string_lossy().into_owned());
        }
        let mut code = crate::cmds::dispatch(&build_args);
        if code != 0 {
            // 回退到最小参数形式，保证至少能生成镜像
            let _ = std::fs::remove_file(&tmp_out);
            eprintln!("{name}: 带完整参数的 mkerofs 失败，尝试默认参数重试");
            code = crate::cmds::dispatch(&[
                "mkerofs".to_string(),
                src_str.clone(),
                tmp_str.clone(),
            ]);
        }

        if let Some(fc) = &filtered_fc {
            let _ = std::fs::remove_file(fc);
        }

        if code != 0 || !tmp_out.exists() {
            eprintln!("dna packproj: {name}: 打包失败");
            let _ = std::fs::remove_file(&tmp_out);
            failed.push(name.clone());
            continue;
        }

        let pct = if total_entries == 0 { 100 } else { 100 };
        eprintln!("[{total_entries}/{total_entries} {pct}%]");

        let new_size = std::fs::metadata(&tmp_out).map(|m| m.len()).unwrap_or(0);
        if new_size % 4096 != 0 {
            eprintln!(
                "警告: {name}: 新镜像大小 {new_size} 不是 4096 的倍数"
            );
        }

        // 备份旧镜像并替换
        let mut move_err: Option<String> = None;
        if target.exists() {
            if no_backup {
                if let Err(e) = std::fs::remove_file(&target) {
                    move_err = Some(format!("删除旧镜像失败: {e}"));
                }
            } else {
                let _ = std::fs::remove_file(&backup);
                if let Err(e) = std::fs::rename(&target, &backup) {
                    // 跨设备等情况下退到拷贝
                    if let Err(e2) = std::fs::copy(&target, &backup) {
                        move_err = Some(format!("备份旧镜像失败: {e} / {e2}"));
                    } else {
                        let _ = std::fs::remove_file(&target);
                    }
                }
            }
        }
        if move_err.is_none() {
            if let Err(e) = std::fs::rename(&tmp_out, &target) {
                if let Err(e2) = std::fs::copy(&tmp_out, &target) {
                    move_err = Some(format!("移动新镜像失败: {e} / {e2}"));
                } else {
                    let _ = std::fs::remove_file(&tmp_out);
                }
            }
        }
        if let Some(err) = move_err {
            eprintln!("dna packproj: {name}: {err}");
            failed.push(name.clone());
            continue;
        }

        let old_size = std::fs::metadata(&backup).ok().map(|m| m.len())
            .or(pre_existing_size)
            .or_else(|| parse_info_size(&info_path));
        let elapsed = part_start.elapsed().as_secs_f64();
        match old_size {
            Some(old) => println!(
                "{name}: 完成 {}，新大小 {}，旧大小 {}",
                fmt_elapsed(elapsed),
                fmt_mb(new_size),
                fmt_mb(old)
            ),
            None => println!(
                "{name}: 完成 {}，新大小 {}，旧大小未知",
                fmt_elapsed(elapsed),
                fmt_mb(new_size)
            ),
        }
        succeeded.push(name.clone());
    }

    // 汇总
    println!("--- 汇总 ---");
    if succeeded.is_empty() {
        println!("成功: （无）");
    } else {
        println!("成功: {}", succeeded.join(" "));
    }
    if failed.is_empty() {
        println!("失败: （无）");
    } else {
        println!("失败: {}", failed.join(" "));
    }
    let mut total_img: u64 = 0;
    let mut img_count: u64 = 0;
    if let Ok(rd) = std::fs::read_dir(&out_dir) {
        for e in rd.flatten() {
            let p = e.path();
            let fname = e.file_name().to_string_lossy().into_owned();
            if fname.ends_with(".img") {
                if let Ok(m) = std::fs::metadata(&p) {
                    total_img += m.len();
                    img_count += 1;
                }
            }
        }
    }
    println!(
        "输出目录 {} 中共有 {} 个 .img，总大小 {}（{}）",
        out_dir.display(),
        img_count,
        fmt_mb(total_img),
        total_img
    );
    println!("总耗时 {}", fmt_elapsed(total_start.elapsed().as_secs_f64()));

    if failed.is_empty() {
        0
    } else {
        1
    }
}
