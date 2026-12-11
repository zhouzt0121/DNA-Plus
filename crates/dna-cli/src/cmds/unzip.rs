use dna_core::unzip::{self, UnzipOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

const USAGE: &str =
    "Usage: unzip [-o|-n] [-q] [-l] [-p] [-d exdir] file.zip [member ...] [-x xmember ...]";

pub fn run(args: &[String]) -> i32 {
    let mut overwrite: Option<bool> = None;
    let mut quiet = false;
    let mut list_mode = false;
    let mut pipe_mode = false;
    let mut exdir = PathBuf::from(".");
    let mut include: Vec<String> = Vec::new();
    let mut exclude: Vec<String> = Vec::new();
    let mut zip_path: Option<PathBuf> = None;
    let mut in_exclude = false;

    let mut i = 1usize;
    while i < args.len() {
        let arg = &args[i];
        i += 1;
        if in_exclude {
            exclude.push(arg.clone());
            continue;
        }
        if arg == "--" {
            // Remaining args are positional.
            while i < args.len() {
                let a = args[i].clone();
                i += 1;
                if zip_path.is_none() {
                    zip_path = Some(PathBuf::from(a));
                } else {
                    include.push(a);
                }
            }
            break;
        } else if arg == "-x" {
            in_exclude = true;
        } else if arg.starts_with("-x") && arg.len() > 2 {
            exclude.push(arg[2..].to_string());
            in_exclude = true;
        } else if arg.starts_with('-') && arg.len() > 1 {
            // Combined short flags, e.g. -oq, -d<dir>.
            let chars: Vec<char> = arg[1..].chars().collect();
            let mut j = 0usize;
            let mut consumed_next = false;
            while j < chars.len() {
                match chars[j] {
                    'o' => overwrite = Some(true),
                    'n' => overwrite = Some(false),
                    'q' => quiet = true,
                    'l' => list_mode = true,
                    'p' => pipe_mode = true,
                    'd' => {
                        let rest: String = chars[j + 1..].iter().collect();
                        if !rest.is_empty() {
                            exdir = PathBuf::from(rest);
                        } else if i < args.len() {
                            exdir = PathBuf::from(&args[i]);
                            i += 1;
                            consumed_next = true;
                        } else {
                            eprintln!("{}", USAGE);
                            return 1;
                        }
                        break;
                    }
                    'x' => {
                        let rest: String = chars[j + 1..].iter().collect();
                        if !rest.is_empty() {
                            exclude.push(rest);
                        }
                        in_exclude = true;
                        break;
                    }
                    other => {
                        eprintln!("unzip: unknown option: -{}", other);
                        return 1;
                    }
                }
                j += 1;
            }
            let _ = consumed_next;
        } else if zip_path.is_none() {
            zip_path = Some(PathBuf::from(arg));
        } else {
            include.push(arg.clone());
        }
    }

    let zip_path = match zip_path {
        Some(p) => p,
        None => {
            eprintln!("{}", USAGE);
            return 1;
        }
    };

    if list_mode {
        return match unzip::list(&zip_path) {
            Ok(entries) => {
                println!("Archive:  {}", zip_path.display());
                println!("  Length  Name");
                println!("--------  ----");
                let mut total: u64 = 0;
                for (name, size) in &entries {
                    println!("{:>8}  {}", size, name);
                    total += *size;
                }
                println!("--------  ----");
                println!("{:>8}  {} files", total, entries.len());
                0
            }
            Err(e) => {
                eprintln!("unzip: {}", e);
                1
            }
        };
    }

    if pipe_mode {
        let entries = match unzip::list(&zip_path) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("unzip: {}", e);
                return 1;
            }
        };
        let stdout = std::io::stdout();
        let mut lock = stdout.lock();
        for (name, _) in &entries {
            if !exclude.is_empty() && unzip::glob_match(&exclude[exclude.len() - 1], name) {
                // fallthrough to any-match below
            }
            let excluded = exclude.iter().any(|p| unzip::glob_match(p, name));
            let included = include.is_empty()
                || include.iter().any(|p| unzip::glob_match(p, name));
            if excluded || !included {
                continue;
            }
            if let Err(e) = unzip::extract_to_writer(&zip_path, name, &mut lock) {
                eprintln!("unzip: {}", e);
                return 1;
            }
        }
        let _ = lock.flush();
        return 0;
    }

    let opts = UnzipOptions {
        overwrite,
        quiet,
        exdir,
        include,
        exclude,
    };
    match unzip::unzip(&zip_path, &opts) {
        Ok(_) => 0,
        Err(e) => {
            eprintln!("unzip: {}", e);
            1
        }
    }
}

#[allow(dead_code)]
fn _path_ref(_: &Path) {}
