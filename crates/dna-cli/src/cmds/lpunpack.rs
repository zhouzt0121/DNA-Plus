use dna_core::lp::unpack::{list, strip_slot_suffix, unpack};
use std::collections::HashSet;
use std::path::PathBuf;

const USAGE: &str = "Usage: lpunpack [options] SUPER_IMAGE [OUTPUT_DIR]\n\
Options:\n\
  -i, --image=IMAGE    extra super image\n\
  -p, --partition=NAME partition to extract (repeatable)\n\
  -S, --slot=NUM       metadata slot (default 0)\n\
  -l, --list           list partitions\n\
  -h, --help           show help\n";

pub fn run(args: &[String]) -> i32 {
    let mut images: Vec<PathBuf> = Vec::new();
    let mut partitions: Vec<String> = Vec::new();
    let mut slot: u32 = 0;
    let mut list_mode = false;
    let mut positional: Vec<String> = Vec::new();

    let mut i = 1usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "-h" || arg == "--help" {
            print!("{USAGE}");
            return 0;
        } else if arg == "-l" || arg == "--list" {
            list_mode = true;
        } else if let Some(v) = arg.strip_prefix("--image=") {
            images.push(PathBuf::from(v));
        } else if arg == "--image" {
            i += 1;
            if i >= args.len() { eprintln!("lpunpack: --image requires a value"); return 1; }
            images.push(PathBuf::from(&args[i]));
        } else if let Some(v) = arg.strip_prefix("--partition=") {
            push_partitions(&mut partitions, v);
        } else if arg == "--partition" {
            i += 1;
            if i >= args.len() { eprintln!("lpunpack: --partition requires a value"); return 1; }
            push_partitions(&mut partitions, &args[i]);
        } else if let Some(v) = arg.strip_prefix("--slot=") {
            match v.parse::<u32>() { Ok(n) => slot = n, Err(_) => { eprintln!("lpunpack: invalid slot: {v}"); return 1; } }
        } else if arg == "--slot" {
            i += 1;
            if i >= args.len() { eprintln!("lpunpack: --slot requires a value"); return 1; }
            match args[i].parse::<u32>() { Ok(n) => slot = n, Err(_) => { eprintln!("lpunpack: invalid slot"); return 1; } }
        } else if arg.starts_with("--") {
            eprintln!("lpunpack: unknown option: {arg}");
            return 1;
        } else if arg.starts_with('-') && arg.len() > 1 {
            // short options, may be combined booleans or take a value
            let chars: Vec<char> = arg[1..].chars().collect();
            let mut j = 0;
            let mut consumed_next = false;
            while j < chars.len() {
                let c = chars[j];
                match c {
                    'h' => { print!("{USAGE}"); return 0; }
                    'l' => { list_mode = true; j += 1; }
                    'i' | 'p' | 'S' => {
                        let rest: String = chars[j + 1..].iter().collect();
                        let value = if !rest.is_empty() {
                            rest
                        } else {
                            if i + 1 >= args.len() { eprintln!("lpunpack: -{c} requires a value"); return 1; }
                            consumed_next = true;
                            args[i + 1].clone()
                        };
                        match c {
                            'i' => images.push(PathBuf::from(&value)),
                            'p' => push_partitions(&mut partitions, &value),
                            'S' => match value.parse::<u32>() { Ok(n) => slot = n, Err(_) => { eprintln!("lpunpack: invalid slot: {value}"); return 1; } },
                            _ => {}
                        }
                        break;
                    }
                    _ => { eprintln!("lpunpack: unknown option: -{c}"); return 1; }
                }
            }
            if consumed_next { i += 1; }
        } else {
            positional.push(arg.clone());
        }
        i += 1;
    }

    if positional.is_empty() {
        eprint!("{USAGE}");
        return 1;
    }
    let super_img = PathBuf::from(&positional[0]);
    let out_dir = if positional.len() > 1 { PathBuf::from(&positional[1]) } else { PathBuf::from(".") };

    if list_mode {
        return match list(&super_img, slot) {
            Ok(entries) => {
                let mut seen: HashSet<String> = HashSet::new();
                for (name, size) in entries {
                    if size == 0 { continue; }
                    let stripped = strip_slot_suffix(&name).to_string();
                    if !seen.insert(stripped.clone()) { continue; }
                    println!("{stripped}|{stripped}.img ({size})");
                }
                0
            }
            Err(e) => { eprintln!("lpunpack: {e}"); 1 }
        };
    }

    match unpack(&super_img, &images, &out_dir, &partitions, slot) {
        Ok(_) => 0,
        Err(e) => {
            let msg = e.to_string();
            if msg.starts_with("Could not find partition:") {
                eprintln!("{msg}");
            } else {
                eprintln!("lpunpack: {msg}");
            }
            1
        }
    }
}

fn push_partitions(out: &mut Vec<String>, v: &str) {
    for part in v.split(|c: char| c == ',' || c.is_whitespace()) {
        if !part.is_empty() {
            out.push(part.to_string());
        }
    }
}
