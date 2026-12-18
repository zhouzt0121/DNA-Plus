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
    ("erofs-check", "校验 erofs 镜像"),
    ("lpunpack", "分解 super"),
    ("lpmake", "合成 super"),
    ("img2simg", "raw 转 sparse"),
    ("simg2img", "sparse 转 raw"),
    ("payload", "解包 payload.bin"),
    ("payload-pack", "生成 payload.bin (OTA payload)"),
    ("plugins", "列出已注册插件 (v1 仅编译期注册)"),
    ("plugin", "插件管理: plugin list|info <name>|run <name> [args]"),
];

/// Usage goes to stdout so `dna --help | grep <cmd>` works; error lines
/// still go to stderr.
fn print_usage() {
    use std::io::Write as _;
    let mut out = std::io::stdout().lock();
    let _ = write!(
        out,
        "Usage: dna <command> [args...]\n\n   DNA+ (Rust) — based on DNA-Android by tao1996\n\ncommands:\n"
    );
    for (name, desc) in COMMANDS {
        let _ = writeln!(out, "  {:<12} {}", name, desc);
    }
    let _ = out.flush();
}

fn print_plugin_list(registry: &dna_core::plugin::PluginRegistry) {
    if registry.is_empty() {
        eprintln!("no plugins registered (plugin API v1: compile-time registration only)");
        return;
    }
    for m in registry.manifests() {
        eprintln!("{:<16} {} ({})", m.name, m.description, m.version);
    }
}

/// Handles `dna plugin list|info <name>|run <name> [args...]`.
/// `rest[0]` is "plugin".
fn run_plugin_mgmt(rest: &[String], registry: &dna_core::plugin::PluginRegistry) -> i32 {
    let sub = rest.get(1).map(|s| s.as_str()).unwrap_or("");
    match sub {
        "list" => {
            print_plugin_list(registry);
            0
        }
        "info" => {
            let Some(name) = rest.get(2) else {
                eprintln!("Usage: dna plugin info <name>");
                return 1;
            };
            match registry.manifest(name) {
                Some(m) => {
                    eprintln!("name:        {}", m.name);
                    eprintln!("description: {}", m.description);
                    eprintln!("version:     {}", m.version);
                    eprintln!("api_version: {}", m.api_version);
                    0
                }
                None => {
                    eprintln!("plugin info: unknown plugin '{name}'");
                    1
                }
            }
        }
        "run" => {
            let Some(name) = rest.get(2) else {
                eprintln!("Usage: dna plugin run <name> [args...]");
                return 1;
            };
            let mut args = vec![name.clone()];
            args.extend(rest[3..].iter().cloned());
            match registry.invoke(name, &args) {
                Ok(code) => code,
                Err(e) => {
                    eprintln!("plugin run: {e}");
                    1
                }
            }
        }
        _ => {
            eprintln!("Usage: dna plugin list|info <name>|run <name> [args...]");
            1
        }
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

    // Plugin API v1: compile-time registration only. No filesystem,
    // environment, PATH, or native-code loading (see dna_core::plugin).
    let registry = dna_core::plugin::default_registry();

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
        "erofs-check" | "erofs_check" => cmds::erofs_check::run(rest),
        "lpunpack" => cmds::lpunpack::run(rest),
        "lpmake" => cmds::lpmake::run(rest),
        "img2simg" => cmds::img2simg::run(rest),
        "simg2img" => cmds::simg2img::run(rest),
        "payload" => cmds::payload::run(rest),
        "payload-pack" | "payloadpack" => cmds::payloadpack::run(rest),
        "plugins" => {
            print_plugin_list(&registry);
            0
        }
        "plugin" => run_plugin_mgmt(rest, &registry),
        _ => {
            if registry.get(cmd).is_some() {
                match registry.invoke(cmd, rest) {
                    Ok(code) => code,
                    Err(e) => {
                        eprintln!("{}: {e}", prog);
                        1
                    }
                }
            } else {
                eprint!("{}: '{}' is not a valid subcommand.\n", prog, cmd);
                print_usage();
                std::process::exit(1);
            }
        }
    };
    std::process::exit(code);
}
