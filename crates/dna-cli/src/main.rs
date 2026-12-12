mod cmds;

const COMMANDS: &[(&str, &str)] = &[
    ("zstd", "zstd 压缩/解压"),
    ("unzip", "解压 ZIP"),
    ("gettype", "读取文件格式"),
    ("getsize", "读取目录大小"),
    ("fspatch", "修补 fs_config"),
    ("extract", "分解镜像"),
    ("repack_boot", "合成 boot / vendor_boot"),
    ("sdat2img", "还原 new.dat / new.dat.br"),
    ("dat-br", "还原 new.dat.br 为 .img (自动查找 transfer.list)"),
    ("mke2fs", "合成 ext4"),
    ("resize2fs", "调整 ext4 大小"),
    ("mkerofs", "合成 erofs"),
    ("lpunpack", "分解 super"),
    ("lpmake", "合成 super"),
    ("img2simg", "raw 转 sparse"),
    ("simg2img", "sparse 转 raw"),
    ("payload", "解包 payload.bin"),
    ("payload-pack", "生成 payload.bin (OTA payload)"),
];

fn print_usage() {
    eprint!("Usage: dna <command> [args...]\n\n   DNA+ (Rust) — based on DNA-Android by tao1996\n\ncommands:\n");
    for (name, desc) in COMMANDS {
        eprint!("  {:<12} {}\n", name, desc);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let prog = args.first().cloned().unwrap_or_else(|| "dna".to_string());

    if args.len() < 2 {
        print_usage();
        std::process::exit(1);
    }

    let cmd = args[1].as_str();

    match cmd {
        "-h" | "--help" | "help" => {
            print_usage();
            std::process::exit(0);
        }
        "-v" | "--version" | "version" => {
            eprintln!(
                "dna-plus {} (dna-tools 1.0.0 compatible)",
                env!("CARGO_PKG_VERSION")
            );
            std::process::exit(0);
        }
        _ => {}
    }

    let rest = &args[1..];
    let code = match cmd {
        "zstd" => cmds::zstd::run(rest),
        "unzip" => cmds::unzip::run(rest),
        "gettype" => cmds::gettype::run(rest),
        "getsize" => cmds::getsize::run(rest),
        "fspatch" => cmds::fspatch::run(rest),
        "extract" => cmds::extract::run(rest),
        "repack_boot" => cmds::repack_boot::run(rest),
        "sdat2img" => cmds::sdat2img::run(rest),
        "dat-br" | "dat_br" | "datbr" => cmds::dat_br::run(rest),
        "mke2fs" => cmds::mke2fs::run(rest),
        "resize2fs" => cmds::resize2fs::run(rest),
        "mkerofs" => cmds::mkerofs::run(rest),
        "lpunpack" => cmds::lpunpack::run(rest),
        "lpmake" => cmds::lpmake::run(rest),
        "img2simg" => cmds::img2simg::run(rest),
        "simg2img" => cmds::simg2img::run(rest),
        "payload" => cmds::payload::run(rest),
        "payload-pack" | "payloadpack" => cmds::payloadpack::run(rest),
        _ => {
            eprint!("{}: '{}' is not a valid subcommand.\n", prog, cmd);
            print_usage();
            std::process::exit(1);
        }
    };
    std::process::exit(code);
}
