//! `payload-pack` CLI: generate an OTA `payload.bin` (payload) from partition images.
//!
//! Usage:
//!   dna payload-pack <output.bin> <part.img> [part2.img ...]
//!   dna payload-pack -o <output.bin> [--block-size N] <part.img> [...]
//!   dna payload-pack -o <output.bin> -p boot=boot.img -p vendor=vendor.img
//!   dna payload-pack <output.bin> <directory>   (packs every *.img in it, sorted)
//!
//! Partition names default to the file stem (`vendor_boot.img` -> `vendor_boot`).
//!
//! NOTE: `pack.rs` is included below; it already imports `PathBuf`, so this
//! file must not re-import it (E0252), and `pack.rs` must not contain `//!`.

include!("../../../dna-core/src/payload/pack.rs");

const USAGE: &str = "Usage: dna payload-pack [-o <output.bin>] [--block-size N] \
[-p name=path ...] <output.bin> <partition.img>...";

fn partition_name_for(path: &std::path::Path) -> String {
    match path.file_stem() {
        Some(s) => {
            let name = s.to_string_lossy().into_owned();
            if name.is_empty() { "partition".to_string() } else { name }
        }
        None => "partition".to_string(),
    }
}

fn expand_inputs(
    positionals: &[String],
    named: &[(String, PathBuf)],
    out: &mut Vec<PartitionInput>,
) -> Result<(), String> {
    for (name, path) in named {
        out.push(PartitionInput::new(name.clone(), path.clone()));
    }
    for raw in positionals {
        let path = PathBuf::from(raw);
        if path.is_dir() {
            let mut entries: Vec<PathBuf> = Vec::new();
            let rd = std::fs::read_dir(&path).map_err(|e| e.to_string())?;
            for e in rd {
                let e = e.map_err(|e| e.to_string())?;
                let p = e.path();
                if p.is_file() && p.extension().map(|x| x == "img").unwrap_or(false) {
                    entries.push(p);
                }
            }
            entries.sort();
            if entries.is_empty() {
                return Err(format!("no .img files in directory: {}", raw));
            }
            for p in entries {
                let name = partition_name_for(&p);
                out.push(PartitionInput::new(name, p));
            }
        } else {
            let name = partition_name_for(&path);
            out.push(PartitionInput::new(name, path));
        }
    }
    Ok(())
}

fn next_value(
    args: &[String],
    i: &mut usize,
    inline: Option<String>,
    opt: &str,
) -> Result<String, String> {
    if let Some(v) = inline {
        return Ok(v);
    }
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| format!("missing value for {}", opt))
}

pub fn run(args: &[String]) -> i32 {
    let mut output: Option<PathBuf> = None;
    let mut block_size: u32 = 4096;
    let mut named: Vec<(String, PathBuf)> = Vec::new();
    let mut positionals: Vec<String> = Vec::new();
    let mut i = 1usize;
    let mut only_positional = false;
    while i < args.len() {
        let arg = args[i].clone();
        if only_positional {
            positionals.push(arg);
            i += 1;
            continue;
        }
        if arg == "--" {
            only_positional = true;
            i += 1;
            continue;
        }
        if arg.starts_with('-') && arg.len() > 1 {
            let (key_owned, inline_val): (String, Option<String>) = match arg.split_once('=') {
                Some((k, v)) => (k.to_string(), Some(v.to_string())),
                None => (arg.clone(), None),
            };
            match key_owned.as_str() {
                "-h" | "--help" | "help" => {
                    eprintln!("{}", USAGE);
                    return 0;
                }
                "-o" | "--output" | "--out" => match next_value(args, &mut i, inline_val, &arg) {
                    Ok(v) => output = Some(PathBuf::from(v)),
                    Err(e) => { eprintln!("payload-pack: {}", e); return 1; }
                },
                "--block-size" | "--block_size" => match next_value(args, &mut i, inline_val, &arg) {
                    Ok(v) => match v.parse::<u32>() {
                        Ok(n) => block_size = n,
                        Err(_) => { eprintln!("payload-pack: invalid block size: {}", v); return 1; }
                    },
                    Err(e) => { eprintln!("payload-pack: {}", e); return 1; }
                },
                "-p" | "--partition" => match next_value(args, &mut i, inline_val, &arg) {
                    Ok(v) => {
                        let parsed = v.split_once('=').or_else(|| v.split_once(':'));
                        match parsed {
                            Some((name, path)) if !name.is_empty() && !path.is_empty() => {
                                named.push((name.to_string(), PathBuf::from(path)));
                            }
                            _ => {
                                eprintln!("payload-pack: --partition expects name=path, got: {}", v);
                                return 1;
                            }
                        }
                    }
                    Err(e) => { eprintln!("payload-pack: {}", e); return 1; }
                },
                _ => {
                    eprintln!("payload-pack: unknown option: {}\n{}", arg, USAGE);
                    return 1;
                }
            }
        } else {
            positionals.push(arg);
        }
        i += 1;
    }

    let inputs_positionals: &[String] = if output.is_some() {
        &positionals
    } else if positionals.len() >= 2 {
        output = Some(PathBuf::from(positionals[0].clone()));
        &positionals[1..]
    } else {
        eprintln!("payload-pack: missing output or partition images\n{}", USAGE);
        return 1;
    };
    let output = output.unwrap();

    let mut partitions: Vec<PartitionInput> = Vec::new();
    if let Err(e) = expand_inputs(inputs_positionals, &named, &mut partitions) {
        eprintln!("payload-pack: {}", e);
        return 1;
    }
    if partitions.is_empty() {
        eprintln!("payload-pack: no partitions given\n{}", USAGE);
        return 1;
    }
    for p in &partitions {
        if !p.path.is_file() {
            eprintln!("payload-pack: partition image not found: {}", p.path.display());
            return 1;
        }
        if p.path == output {
            eprintln!("payload-pack: output would overwrite input: {}", p.path.display());
            return 1;
        }
    }
    let total: u64 = partitions.iter()
        .filter_map(|p| std::fs::metadata(&p.path).ok())
        .map(|m| m.len())
        .sum();
    match pack_payload(&partitions, &output, block_size) {
        Ok(()) => {
            eprintln!(
                "payload-pack: wrote {} ({} partitions, {} bytes payload, block_size {})",
                output.display(), partitions.len(), total, block_size
            );
            0
        }
        Err(e) => {
            eprintln!("payload-pack: {}", e);
            1
        }
    }
}
