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
    ("packproj", "按工程目录批量打包 EROFS 分区"),
    ("mksuper", "由各分区镜像合成 super"),
    ("lpdump", "打印 LP 元数据"),
    ("interactive", "交互式命令行模式"),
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

#[derive(Debug, PartialEq, Eq)]
enum MenuChoice {
    Command(&'static str),
    Help,
    Exit,
    Invalid,
}

fn parse_menu_choice(input: &str) -> MenuChoice {
    let input = input.trim();
    match input {
        "q" | "quit" | "exit" => return MenuChoice::Exit,
        "h" | "help" | "?" => return MenuChoice::Help,
        _ => {}
    }

    if let Ok(number) = input.parse::<usize>() {
        return number
            .checked_sub(1)
            .and_then(|index| cmds::TOOLS.get(index).copied())
            .map(MenuChoice::Command)
            .unwrap_or(MenuChoice::Invalid);
    }

    cmds::TOOLS
        .iter()
        .copied()
        .find(|name| *name == input)
        .map(MenuChoice::Command)
        .unwrap_or(MenuChoice::Invalid)
}

fn parse_args_line(input: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut token_started = false;

    let mut characters = input.chars().peekable();
    while let Some(ch) = characters.next() {
        if escaped {
            current.push(ch);
            token_started = true;
            escaped = false;
            continue;
        }

        if let Some(delimiter) = quote {
            if ch == delimiter {
                quote = None;
            } else if delimiter == '"' && ch == '\\' {
                if matches!(characters.peek().copied(), Some('"') | Some('\\')) {
                    escaped = true;
                } else {
                    current.push(ch);
                }
            } else {
                current.push(ch);
            }
            continue;
        }

        match ch {
            '\\' => {
                token_started = true;
                match characters.peek().copied() {
                    Some(next) if next.is_whitespace() || matches!(next, '\\' | '\'' | '"') => {
                        escaped = true;
                    }
                    Some(_) => current.push(ch),
                    None => escaped = true,
                }
            }
            '\'' | '"' => {
                quote = Some(ch);
                token_started = true;
            }
            c if c.is_whitespace() => {
                if token_started {
                    args.push(std::mem::take(&mut current));
                    token_started = false;
                }
            }
            _ => {
                current.push(ch);
                token_started = true;
            }
        }
    }

    if escaped {
        return Err("行末的反斜杠缺少要转义的字符".to_string());
    }
    if let Some(delimiter) = quote {
        return Err(format!("引号 {delimiter} 未闭合"));
    }
    if token_started {
        args.push(current);
    }
    Ok(args)
}

fn interactive_loop<R, W, E, F>(
    input: &mut R,
    output: &mut W,
    errors: &mut E,
    mut dispatch: F,
) -> i32
where
    R: std::io::BufRead,
    W: std::io::Write,
    E: std::io::Write,
    F: FnMut(&[String]) -> i32,
{
    loop {
        let _ = writeln!(output, "\nDNA+ 交互式命令行");
        for (index, command) in cmds::TOOLS.iter().enumerate() {
            let _ = writeln!(output, "  {:>2}. {}", index + 1, command);
        }
        let _ = writeln!(output, "输入编号或命令名；h 查看帮助，q 退出。");
        let _ = write!(output, "命令 > ");
        let _ = output.flush();

        let mut choice_line = String::new();
        match input.read_line(&mut choice_line) {
            Ok(0) => return 0,
            Ok(_) => {}
            Err(error) => {
                let _ = writeln!(errors, "读取命令选择失败: {error}");
                return 1;
            }
        }

        match parse_menu_choice(&choice_line) {
            MenuChoice::Exit => return 0,
            MenuChoice::Help => {
                let _ = write!(output, "{}", cmds::usage());
                continue;
            }
            MenuChoice::Invalid => {
                let _ = writeln!(
                    errors,
                    "无效选择 '{}'; 请输入列表中的编号或命令名。",
                    choice_line.trim()
                );
                continue;
            }
            MenuChoice::Command(command) => {
                let _ = writeln!(
                    output,
                    "为 {command} 输入参数（带空格的路径请加引号；q 返回菜单）："
                );
                let _ = write!(output, "参数 > ");
                let _ = output.flush();

                let mut args_line = String::new();
                match input.read_line(&mut args_line) {
                    Ok(0) => return 0,
                    Ok(_) => {}
                    Err(error) => {
                        let _ = writeln!(errors, "读取命令参数失败: {error}");
                        return 1;
                    }
                }
                if args_line.trim() == "q" {
                    continue;
                }

                let parsed_args = match parse_args_line(&args_line) {
                    Ok(args) => args,
                    Err(error) => {
                        let _ = writeln!(errors, "参数格式错误: {error}");
                        continue;
                    }
                };
                let mut command_args = Vec::with_capacity(parsed_args.len() + 1);
                command_args.push(command.to_string());
                command_args.extend(parsed_args);
                let status = dispatch(&command_args);
                if status != 0 {
                    let _ = writeln!(
                        errors,
                        "命令 {command} 返回退出码 {status}，可继续选择命令。"
                    );
                }
            }
        }
    }
}

fn run_interactive() -> i32 {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let stderr = std::io::stderr();
    let mut input = stdin.lock();
    let mut output = stdout.lock();
    let mut errors = stderr.lock();
    interactive_loop(&mut input, &mut output, &mut errors, cmds::dispatch)
}

#[cfg(test)]
mod interactive_tests {
    use super::{interactive_loop, parse_args_line, parse_menu_choice, MenuChoice};
    use std::io::Cursor;

    #[test]
    fn menu_accepts_number_and_command_name() {
        assert_eq!(parse_menu_choice("1"), MenuChoice::Command("zstd"));
        assert_eq!(parse_menu_choice("mkerofs"), MenuChoice::Command("mkerofs"));
    }

    #[test]
    fn menu_rejects_unknown_and_out_of_range_choices() {
        assert_eq!(parse_menu_choice("0"), MenuChoice::Invalid);
        assert_eq!(parse_menu_choice("999"), MenuChoice::Invalid);
        assert_eq!(parse_menu_choice("not-a-command"), MenuChoice::Invalid);
    }

    #[test]
    fn argument_parser_preserves_quoted_and_escaped_spaces() {
        let parsed = parse_args_line(
            r#"--out "dir with space/out.img" 'single path.img' escaped\ space """#,
        )
        .unwrap();
        assert_eq!(
            parsed,
            vec![
                "--out",
                "dir with space/out.img",
                "single path.img",
                "escaped space",
                ""
            ]
        );
        assert_eq!(
            parse_args_line(r#""C:\Users\Tester\ROM image.img""#).unwrap(),
            vec![r"C:\Users\Tester\ROM image.img"]
        );
        assert_eq!(
            parse_args_line(r"C:\temp\super.img").unwrap(),
            vec![r"C:\temp\super.img"]
        );
        assert!(parse_args_line("'unterminated").is_err());
        assert!(parse_args_line("trailing\\").is_err());
    }

    #[test]
    fn invalid_selection_reports_error_and_loop_continues() {
        let mut input = Cursor::new("999\ngettype\n\"path with space.img\"\nq\n");
        let mut output = Vec::new();
        let mut errors = Vec::new();
        let mut dispatched = Vec::<Vec<String>>::new();

        let status = interactive_loop(&mut input, &mut output, &mut errors, |args| {
            dispatched.push(args.to_vec());
            0
        });

        assert_eq!(status, 0);
        assert_eq!(
            dispatched,
            vec![vec![
                "gettype".to_string(),
                "path with space.img".to_string()
            ]]
        );
        assert!(String::from_utf8(errors)
            .unwrap()
            .contains("无效选择 '999'"));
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
        "interactive" => std::process::exit(run_interactive()),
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
        "packproj" => cmds::packproj::run(rest),
        "mksuper" => cmds::mksuper::run(rest),
        "lpdump" => cmds::lpdump::run(rest),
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
