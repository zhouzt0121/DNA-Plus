use std::path::PathBuf;

fn usage(prog: &str) {
    eprint!(
        "usage: {} -i <image> -o <outdir> [-t <format>]\n\
         \n\
         \x20 -i <image>    input image path (required)\n\
         \x20 -o <outdir>   output directory (required)\n\
         \x20 -t <format>   force format, default: auto\n\
         \x20               format: sparse, boot, erofs, ext, f2fs\n\
         \n",
        prog
    );
}

fn take_value(args: &[String], i: &mut usize, a: &str, opt: &str) -> Result<String, i32> {
    if a.len() > 2 {
        return Ok(a[2..].to_string());
    }
    if *i + 1 >= args.len() {
        eprintln!("option {} needs value", opt);
        return Err(1);
    }
    *i += 1;
    Ok(args[*i].clone())
}

pub fn run(args: &[String]) -> i32 {
    let prog: &str = args.get(0).map(|s| s.as_str()).unwrap_or("extract");

    let mut image: Option<String> = None;
    let mut outdir: Option<String> = None;
    let mut fmt_name: String = "auto".to_string();

    let mut i: usize = 1;
    while i < args.len() {
        let a = args[i].clone();

        if a == "-h" || a == "--help" {
            usage(prog);
            return 0;
        } else if a.starts_with("-i") {
            match take_value(args, &mut i, &a, "-i") {
                Ok(v) => image = Some(v),
                Err(code) => return code,
            }
        } else if a.starts_with("-o") {
            match take_value(args, &mut i, &a, "-o") {
                Ok(v) => outdir = Some(v),
                Err(code) => return code,
            }
        } else if a.starts_with("-t") {
            match take_value(args, &mut i, &a, "-t") {
                Ok(v) => fmt_name = v,
                Err(code) => return code,
            }
        } else {
            eprintln!("unknown option: {}", a);
            usage(prog);
            return 1;
        }
        i += 1;
    }

    let image_str = match image {
        Some(v) if !v.is_empty() => v,
        _ => {
            usage(prog);
            return 1;
        }
    };
    let outdir_str = match outdir {
        Some(v) if !v.is_empty() => v,
        _ => {
            usage(prog);
            return 1;
        }
    };

    let abs_image = match std::path::absolute(PathBuf::from(&image_str)) {
        Ok(p) => p,
        Err(_) => {
            eprintln!("error: cannot resolve paths to absolute");
            return 1;
        }
    };
    let abs_outdir = match std::path::absolute(PathBuf::from(&outdir_str)) {
        Ok(p) => p,
        Err(_) => {
            eprintln!("error: cannot resolve paths to absolute");
            return 1;
        }
    };

    let resolved_fmt: String = if fmt_name == "auto" {
        dna_core::gettype::gettype(&abs_image)
            .map(|s| s.to_string())
            .unwrap_or_else(|_| "unknown".to_string())
    } else {
        fmt_name.clone()
    };

    match dna_core::extract::extract(&abs_image, &abs_outdir, Some(&resolved_fmt)) {
        Ok(_) => 0,
        Err(e) => {
            eprintln!(
                "error: failed to extract '{}' as {}: {}",
                abs_image.display(),
                resolved_fmt,
                e
            );
            3
        }
    }
}
