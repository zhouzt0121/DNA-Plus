use std::path::PathBuf;

fn usage(prog: &str) {
    eprint!(
        "usage: {} repack -i <src.img> -o <out.img> [-d <indir>] [-k]\n\
         \n\
         \x20 -i <src.img>    原始 boot 镜像路径（支持绝对路径）\n\
         \x20 -o <out.img>    输出镜像路径（支持绝对路径）\n\
         \x20 -d <indir>      解包文件目录（默认当前目录）\n\
         \x20 -k              跳过压缩\n",
        prog
    );
}

pub fn run(args: &[String]) -> i32 {
    let prog: &str = if args.is_empty() { "repack_boot" } else { &args[0] };
    let mut src_img: Option<String> = None;
    let mut out_img: Option<String> = None;
    let mut in_dir: Option<String> = None;
    let mut skip_comp = false;

    let mut i = 1usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            i += 1;
            break;
        }
        if !arg.starts_with('-') || arg == "-" {
            usage(prog);
            return 1;
        }
        // getopt-style cluster: -ix, -i x, -k, -ki x, ...
        let chars: Vec<char> = arg[1..].chars().collect();
        let mut j = 0usize;
        let mut consumed_next = false;
        let mut bad = false;
        while j < chars.len() {
            let c = chars[j];
            match c {
                'k' => {
                    skip_comp = true;
                    j += 1;
                }
                'i' | 'o' | 'd' => {
                    // value is rest of this arg, or next arg
                    let rest: String = chars[j + 1..].iter().collect();
                    let value: String = if !rest.is_empty() {
                        rest
                    } else if i + 1 < args.len() {
                        consumed_next = true;
                        args[i + 1].clone()
                    } else {
                        bad = true;
                        break;
                    };
                    match c {
                        'i' => src_img = Some(value),
                        'o' => out_img = Some(value),
                        _ => in_dir = Some(value),
                    }
                    j = chars.len();
                }
                _ => {
                    bad = true;
                    break;
                }
            }
        }
        if bad {
            usage(prog);
            return 1;
        }
        i += 1;
        if consumed_next {
            i += 1;
        }
    }
    if i < args.len() {
        usage(prog);
        return 1;
    }

    let (src, out) = match (src_img, out_img) {
        (Some(s), Some(o)) => (s, o),
        _ => {
            usage(prog);
            return 1;
        }
    };

    let in_dir_path: Option<PathBuf> = in_dir.map(PathBuf::from);
    match dna_core::bootimg::repack::repack_boot(
        PathBuf::from(&src).as_path(),
        PathBuf::from(&out).as_path(),
        skip_comp,
        in_dir_path.as_deref(),
    ) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("repack_boot: {}", e);
            1
        }
    }
}
