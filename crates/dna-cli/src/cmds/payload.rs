use std::path::{Path, PathBuf};

const USAGE: &str = "usage: payload [-l] [-o outdir] [-p name,name] [-T threads] <payload.bin|ota.zip>";

pub fn run(args: &[String]) -> i32 {
    let mut list_only = false;
    let mut out_dir = PathBuf::from(".");
    let mut partitions: Vec<String> = Vec::new();
    let mut threads: usize = 1;
    let mut input: Option<PathBuf> = None;

    let mut i = 1usize;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "-l" => list_only = true,
            "-h" | "--help" => {
                eprintln!("{USAGE}");
                return 1;
            }
            "-o" => {
                i += 1;
                match args.get(i) {
                    Some(v) => out_dir = PathBuf::from(v),
                    None => {
                        eprintln!("{USAGE}");
                        return 1;
                    }
                }
            }
            "-p" => {
                i += 1;
                match args.get(i) {
                    Some(v) => {
                        partitions = v
                            .split(',')
                            .map(|p| p.trim().to_string())
                            .filter(|p| !p.is_empty())
                            .collect();
                    }
                    None => {
                        eprintln!("{USAGE}");
                        return 1;
                    }
                }
            }
            "-T" => {
                i += 1;
                match args.get(i).and_then(|v| v.parse::<usize>().ok()).filter(|n| *n > 0) {
                    Some(n) => threads = n,
                    None => {
                        eprintln!("{USAGE}");
                        return 1;
                    }
                }
            }
            _ if arg.starts_with('-') && arg.len() > 1 => {
                eprintln!("{USAGE}");
                return 1;
            }
            _ => {
                if input.is_some() {
                    eprintln!("{USAGE}");
                    return 1;
                }
                input = Some(PathBuf::from(arg));
            }
        }
        i += 1;
    }

    let Some(input) = input else {
        eprintln!("{USAGE}");
        return 1;
    };

    let result = if list_only {
        dna_core::payload::open_info(Path::new(&input)).map(|_| ())
    } else {
        let opts = dna_core::payload::ExtractOptions {
            out_dir,
            partitions,
            threads,
            verify: false,
        };
        dna_core::payload::extract(Path::new(&input), &opts, None)
    };

    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}
