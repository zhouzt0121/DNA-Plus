use dna_core::zstdcmd;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

const USAGE: &str = "Usage: zstd [-d] [-f] [-T#] [-#] [-o FILE] [-c] [--rm] <file>...";

fn resolve_threads(t: u32) -> u32 {
    if t == 0 {
        std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(1)
    } else {
        t
    }
}

fn default_output(input: &Path, decompress: bool) -> Option<PathBuf> {
    let name = input.file_name()?.to_string_lossy().into_owned();
    let parent = input.parent().unwrap_or_else(|| Path::new("."));
    if decompress {
        let stripped = name.strip_suffix(".zst")?;
        if stripped.is_empty() {
            return None;
        }
        Some(parent.join(stripped))
    } else {
        let mut os = input.as_os_str().to_os_string();
        os.push(".zst");
        Some(PathBuf::from(os))
    }
}

pub fn run(args: &[String]) -> i32 {
    let mut decompress = false;
    let mut force = false;
    let mut to_stdout = false;
    let mut quiet = false;
    let mut rm = false;
    let mut ultra = false;
    let mut threads: u32 = 1;
    let mut level: i32 = 3;
    let mut output: Option<PathBuf> = None;
    let mut inputs: Vec<PathBuf> = Vec::new();

    let mut i = 1usize;
    while i < args.len() {
        let arg = args[i].clone();
        i += 1;
        if arg == "--" {
            while i < args.len() {
                inputs.push(PathBuf::from(&args[i]));
                i += 1;
            }
            break;
        } else if arg == "-d" || arg == "--decompress" {
            decompress = true;
        } else if arg == "-z" || arg == "--compress" {
            decompress = false;
        } else if arg == "-f" || arg == "--force" {
            force = true;
        } else if arg == "-c" || arg == "--stdout" {
            to_stdout = true;
        } else if arg == "-q" || arg == "--quiet" {
            quiet = true;
        } else if arg == "-k" || arg == "--keep" {
            rm = false;
        } else if arg == "--rm" {
            rm = true;
        } else if arg == "--ultra" {
            ultra = true;
        } else if arg == "-o" || arg == "--output" {
            if i >= args.len() {
                eprintln!("{}", USAGE);
                return 1;
            }
            output = Some(PathBuf::from(&args[i]));
            i += 1;
        } else if let Some(v) = arg.strip_prefix("--output=") {
            output = Some(PathBuf::from(v));
        } else if arg == "-T" || arg == "--threads" {
            if i >= args.len() {
                eprintln!("zstd: -T requires an argument");
                return 1;
            }
            match args[i].parse::<u32>() {
                Ok(v) => threads = v,
                Err(_) => {
                    eprintln!("zstd: invalid thread count: {}", args[i]);
                    return 1;
                }
            }
            i += 1;
        } else if let Some(v) = arg.strip_prefix("--threads=") {
            match v.parse::<u32>() {
                Ok(v) => threads = v,
                Err(_) => {
                    eprintln!("zstd: invalid thread count: {}", v);
                    return 1;
                }
            }
        } else if arg.starts_with("--") {
            eprintln!("zstd: unknown option: {}", arg);
            return 1;
        } else if arg.starts_with("-T") && arg.len() > 2 {
            match arg[2..].parse::<u32>() {
                Ok(v) => threads = v,
                Err(_) => {
                    eprintln!("zstd: invalid thread count: {}", &arg[2..]);
                    return 1;
                }
            }
        } else if arg.starts_with("-o") && arg.len() > 2 {
            output = Some(PathBuf::from(&arg[2..]));
        } else if arg.starts_with('-') && arg.len() > 1 {
            let body = &arg[1..];
            let mut chars = body.char_indices().peekable();
            while let Some((idx, ch)) = chars.next() {
                match ch {
                    'd' => decompress = true,
                    'z' => decompress = false,
                    'f' => force = true,
                    'c' => to_stdout = true,
                    'q' => quiet = true,
                    'k' => rm = false,
                    'T' => {
                        let rest = &body[idx + 1..];
                        if !rest.is_empty() {
                            match rest.parse::<u32>() {
                                Ok(v) => threads = v,
                                Err(_) => {
                                    eprintln!("zstd: invalid thread count: {}", rest);
                                    return 1;
                                }
                            }
                        } else if i < args.len() {
                            match args[i].parse::<u32>() {
                                Ok(v) => threads = v,
                                Err(_) => {
                                    eprintln!("zstd: invalid thread count: {}", args[i]);
                                    return 1;
                                }
                            }
                            i += 1;
                        } else {
                            eprintln!("zstd: -T requires an argument");
                            return 1;
                        }
                        break;
                    }
                    'o' => {
                        let rest = &body[idx + 1..];
                        if !rest.is_empty() {
                            output = Some(PathBuf::from(rest));
                        } else if i < args.len() {
                            output = Some(PathBuf::from(&args[i]));
                            i += 1;
                        } else {
                            eprintln!("{}", USAGE);
                            return 1;
                        }
                        break;
                    }
                    '0'..='9' => {
                        let rest = &body[idx..];
                        match rest.parse::<i32>() {
                            Ok(v) => level = v,
                            Err(_) => {
                                eprintln!("zstd: invalid level: {}", rest);
                                return 1;
                            }
                        }
                        break;
                    }
                    other => {
                        eprintln!("zstd: unknown option: -{}", other);
                        return 1;
                    }
                }
            }
        } else {
            inputs.push(PathBuf::from(arg));
        }
    }

    if inputs.is_empty() {
        eprintln!("{}", USAGE);
        return 1;
    }
    if output.is_some() && inputs.len() > 1 && !to_stdout {
        eprintln!("zstd: -o cannot be used with multiple inputs");
        return 1;
    }
    if !ultra && level > 19 {
        eprintln!("zstd: level {} is too high (use --ultra for levels above 19)", level);
        return 1;
    }
    if level < 1 || level > 22 {
        eprintln!("zstd: level {} out of range (1..=22)", level);
        return 1;
    }

    let threads = resolve_threads(threads);
    let mut overall = 0;

    for input in &inputs {
        let in_size = std::fs::metadata(input).map(|m| m.len()).unwrap_or(0);

        if to_stdout {
            let stdout = std::io::stdout();
            let mut lock = stdout.lock();
            let result = match File::open(input) {
                Ok(f) => {
                    if decompress {
                        zstdcmd::decompress_stream(f, &mut lock)
                    } else {
                        zstdcmd::compress_stream(f, &mut lock, level, threads)
                    }
                }
                Err(e) => Err(e.into()),
            };
            match result {
                Ok(()) => {
                    let _ = lock.flush();
                }
                Err(e) => {
                    eprintln!("zstd: {}: {}", input.display(), e);
                    overall = 1;
                }
            }
            continue;
        }

        let out_path: PathBuf = match &output {
            Some(o) => o.clone(),
            None => match default_output(input, decompress) {
                Some(p) => p,
                None => {
                    eprintln!(
                        "zstd: {} does not have a .zst suffix (use -o to specify output)",
                        input.display()
                    );
                    overall = 1;
                    continue;
                }
            },
        };

        if out_path.exists() && !force {
            eprintln!(
                "zstd: {} already exists; not overwritten",
                out_path.display()
            );
            overall = 1;
            continue;
        }

        let result = if decompress {
            zstdcmd::decompress_file(input, &out_path)
        } else {
            zstdcmd::compress_file(input, &out_path, level, threads)
        };
        match result {
            Ok(out_size) => {
                if !quiet {
                    let pct = if in_size > 0 {
                        out_size as f64 * 100.0 / in_size as f64
                    } else {
                        0.0
                    };
                    eprintln!(
                        "{} : {:.2}%   ({} => {} bytes, {})",
                        input.display(),
                        pct,
                        in_size,
                        out_size,
                        out_path.display()
                    );
                }
                if rm {
                    let _ = std::fs::remove_file(input);
                }
            }
            Err(e) => {
                eprintln!("zstd: {}: {}", input.display(), e);
                overall = 1;
            }
        }
    }
    overall
}
