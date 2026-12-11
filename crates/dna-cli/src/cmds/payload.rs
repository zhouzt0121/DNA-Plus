use std::path::PathBuf;

use dna_core::payload::{extract_names, open_info, ExtractOptions};

const USAGE: &str =
    "usage: dna payload [-l|--list] [-p|--partitions a,b,c] [-o|--out DIR] [-T|--threads N] [--verify] <payload.bin|ota.zip>";

fn fail_usage() -> i32 {
    eprintln!("{}", USAGE);
    1
}

pub fn run(args: &[String]) -> i32 {
    let mut list = false;
    let mut partitions: Vec<String> = Vec::new();
    let mut out_dir = PathBuf::from("./payload_out");
    let mut threads: usize = 0;
    let mut verify = false;
    let mut input: Option<PathBuf> = None;

    let mut i = 1usize;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "-l" | "--list" => list = true,
            "--verify" => verify = true,
            "-p" | "--partitions" => {
                i += 1;
                if i >= args.len() {
                    return fail_usage();
                }
                partitions = args[i]
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            "-o" | "--out" => {
                i += 1;
                if i >= args.len() {
                    return fail_usage();
                }
                out_dir = PathBuf::from(&args[i]);
            }
            "-T" | "--threads" => {
                i += 1;
                if i >= args.len() {
                    return fail_usage();
                }
                match args[i].parse::<usize>() {
                    Ok(n) => threads = n,
                    Err(_) => return fail_usage(),
                }
            }
            _ if a.starts_with("-p=") => {
                partitions = a[3..]
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            _ if a.starts_with("--partitions=") => {
                partitions = a["--partitions=".len()..]
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            _ if a.starts_with("-o=") => {
                out_dir = PathBuf::from(&a[3..]);
            }
            _ if a.starts_with("--out=") => {
                out_dir = PathBuf::from(&a["--out=".len()..]);
            }
            _ if a.starts_with("-T=") => match a[3..].parse::<usize>() {
                Ok(n) => threads = n,
                Err(_) => return fail_usage(),
            },
            _ if a.starts_with("--threads=") => match a["--threads=".len()..].parse::<usize>() {
                Ok(n) => threads = n,
                Err(_) => return fail_usage(),
            },
            _ if a.starts_with('-') => return fail_usage(),
            _ => {
                if input.is_some() {
                    return fail_usage();
                }
                input = Some(PathBuf::from(a));
            }
        }
        i += 1;
    }

    let input = match input {
        Some(p) => p,
        None => return fail_usage(),
    };

    if list {
        return match open_info(&input) {
            Ok(info) => {
                println!("version {}, block size {}", info.version, info.block_size);
                println!("name  size  ops");
                for p in &info.partitions {
                    println!("{}  {}  {}", p.name, p.size, p.ops);
                }
                0
            }
            Err(e) => {
                eprintln!("payload: {}", e);
                1
            }
        };
    }

    let opts = ExtractOptions {
        out_dir: out_dir.clone(),
        partitions,
        threads,
        verify,
    };
    let progress = |name: &str, done: u64, total: u64| {
        if done == total {
            println!("{}.img done", name);
        }
    };
    match extract_names(&input, &opts, Some(&progress)) {
        Ok(names) => {
            println!(
                "Extracted {} partitions to {}",
                names.len(),
                out_dir.display()
            );
            0
        }
        Err(e) => {
            eprintln!("payload: {}", e);
            1
        }
    }
}
