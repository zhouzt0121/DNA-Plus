use dna_core::lp::make::{lpmake, GroupSpec, LpMakeOptions, PartitionSpec};
use std::path::PathBuf;

const USAGE: &str = "Usage: lpmake [options]\n\
Options:\n\
  -d, --device-size=SIZE      device size\n\
  -m, --metadata-size=SIZE    metadata size (multiple of 512, required)\n\
  -s, --metadata-slots=N      metadata slots (required, >=2)\n\
  -p, --partition=name:attrs:size[:group]\n\
  -i, --image=name=path       image for partition\n\
  -g, --group=name:max_size\n\
  -D, --device=name:size[:alignment_offset[:alignment]]\n\
  -n, --super-name=NAME       super partition name (default super)\n\
  -b, --block-size=N          default 4096\n\
  -a, --alignment=N           default 1048576\n\
  -O, --alignment-offset=N    default 0\n\
  -o, --output=FILE           output file (required)\n\
  -S, --sparse                sparse output\n\
  -F, --force-full-image      force full image\n\
  -x, --auto-slot-suffixing   auto slot suffixing\n\
      --virtual-ab            virtual A/B\n\
  -h, --help                  show help\n";

fn parse_size(s: &str) -> Result<u64, String> {
    let s = s.trim();
    if s.is_empty() { return Err("empty size".into()); }
    let mut idx = 0;
    for (i, c) in s.char_indices() {
        if c.is_ascii_digit() { idx = i + c.len_utf8(); } else { break; }
    }
    if idx == 0 { return Err(format!("invalid size: {s}")); }
    let (num, suffix) = s.split_at(idx);
    let n: u64 = num.parse().map_err(|_| format!("invalid size: {s}"))?;
    let mult: u64 = match suffix.to_ascii_uppercase().as_str() {
        "" | "B" => 1,
        "K" | "KB" | "KIB" => 1024,
        "M" | "MB" | "MIB" => 1024 * 1024,
        "G" | "GB" | "GIB" => 1024 * 1024 * 1024,
        "T" | "TB" | "TIB" => 1024u64 * 1024 * 1024 * 1024,
        _ => return Err(format!("invalid size suffix: {s}")),
    };
    Ok(n.saturating_mul(mult))
}

fn parse_attrs(s: &str) -> u32 {
    let mut a = 0u32;
    for part in s.split(',') {
        match part.trim().to_ascii_lowercase().as_str() {
            "none" | "" => {}
            "readonly" | "read-only" | "ro" => a |= 1,
            "slot_suffixed" | "slot-suffixed" => a |= 2,
            "updated" => a |= 4,
            "disabled" => a |= 8,
            _ => {}
        }
    }
    a
}

pub fn run(args: &[String]) -> i32 {
    let mut opts = LpMakeOptions::default();
    let mut metadata_size: Option<u32> = None;
    let mut metadata_slots: Option<u32> = None;
    let mut device_size: Option<u64> = None;
    let mut output: Option<PathBuf> = None;

    let mut i = 1usize;
    while i < args.len() {
        let arg = args[i].clone();
        // helper to get value: inline function via closure not easy; handle cases below
        if arg == "-h" || arg == "--help" {
            print!("{USAGE}");
            return 0;
        } else if arg == "-S" || arg == "--sparse" {
            opts.sparse = true;
        } else if arg == "-F" || arg == "--force-full-image" {
            opts.force_full_image = true;
        } else if arg == "-x" || arg == "--auto-slot-suffixing" {
            opts.auto_slot_suffixing = true;
        } else if arg == "--virtual-ab" {
            opts.virtual_ab = true;
        } else if arg == "-r" || arg == "--read-only" {
            // accepted, not needed
        } else if let Some(v) = arg.strip_prefix("--device-size=") {
            match parse_size(v) { Ok(n) => device_size = Some(n), Err(e) => { eprintln!("lpmake: {e}"); return 1; } }
        } else if let Some(v) = arg.strip_prefix("--metadata-size=") {
            match parse_size(v) { Ok(n) => metadata_size = Some(n as u32), Err(e) => { eprintln!("lpmake: {e}"); return 1; } }
        } else if let Some(v) = arg.strip_prefix("--metadata-slots=") {
            match v.parse::<u32>() { Ok(n) => metadata_slots = Some(n), Err(_) => { eprintln!("lpmake: invalid metadata slots"); return 1; } }
        } else if let Some(v) = arg.strip_prefix("--partition=") {
            match parse_partition(v) { Ok(p) => opts.partitions.push(p), Err(e) => { eprintln!("lpmake: {e}"); return 1; } }
        } else if let Some(v) = arg.strip_prefix("--image=") {
            match parse_image(v) { Ok(p) => opts.images.push(p), Err(e) => { eprintln!("lpmake: {e}"); return 1; } }
        } else if let Some(v) = arg.strip_prefix("--group=") {
            match parse_group(v) { Ok(g) => opts.groups.push(g), Err(e) => { eprintln!("lpmake: {e}"); return 1; } }
        } else if let Some(v) = arg.strip_prefix("--device=") {
            match parse_device(v, &mut opts, &mut device_size) { Ok(()) => {}, Err(e) => { eprintln!("lpmake: {e}"); return 1; } }
        } else if let Some(v) = arg.strip_prefix("--super-name=") {
            opts.super_name = v.to_string();
        } else if let Some(v) = arg.strip_prefix("--block-size=") {
            match v.parse::<u32>() { Ok(n) => opts.block_size = n, Err(_) => { eprintln!("lpmake: invalid block size"); return 1; } }
        } else if let Some(v) = arg.strip_prefix("--alignment=") {
            match parse_size(v) { Ok(n) => opts.alignment = n as u32, Err(e) => { eprintln!("lpmake: {e}"); return 1; } }
        } else if let Some(v) = arg.strip_prefix("--alignment-offset=") {
            match parse_size(v) { Ok(n) => opts.alignment_offset = n as u32, Err(e) => { eprintln!("lpmake: {e}"); return 1; } }
        } else if let Some(v) = arg.strip_prefix("--output=") {
            output = Some(PathBuf::from(v));
        } else if arg == "--device-size" || arg == "--metadata-size" || arg == "--metadata-slots"
            || arg == "--partition" || arg == "--image" || arg == "--group" || arg == "--device"
            || arg == "--super-name" || arg == "--block-size" || arg == "--alignment"
            || arg == "--alignment-offset" || arg == "--output" {
            i += 1;
            if i >= args.len() { eprintln!("lpmake: {arg} requires a value"); return 1; }
            let v = args[i].clone();
            let rc = apply_named(&arg, &v, &mut opts, &mut metadata_size, &mut metadata_slots, &mut device_size, &mut output);
            if rc != 0 { return rc; }
        } else if arg.starts_with("--") {
            eprintln!("lpmake: unknown option: {arg}");
            return 1;
        } else if arg.starts_with('-') && arg.len() > 1 {
            let chars: Vec<char> = arg[1..].chars().collect();
            let mut j = 0;
            let mut consumed_next = false;
            while j < chars.len() {
                let c = chars[j];
                match c {
                    'h' => { print!("{USAGE}"); return 0; }
                    'S' => { opts.sparse = true; j += 1; }
                    'F' => { opts.force_full_image = true; j += 1; }
                    'x' => { opts.auto_slot_suffixing = true; j += 1; }
                    'r' => { j += 1; }
                    'd' | 'm' | 's' | 'p' | 'i' | 'g' | 'D' | 'n' | 'b' | 'a' | 'O' | 'o' => {
                        let rest: String = chars[j + 1..].iter().collect();
                        let value = if !rest.is_empty() {
                            rest
                        } else {
                            if i + 1 >= args.len() { eprintln!("lpmake: -{c} requires a value"); return 1; }
                            consumed_next = true;
                            args[i + 1].clone()
                        };
                        let rc = apply_short(c, &value, &mut opts, &mut metadata_size, &mut metadata_slots, &mut device_size, &mut output);
                        if rc != 0 { return rc; }
                        break;
                    }
                    _ => { eprintln!("lpmake: unknown option: -{c}"); return 1; }
                }
            }
            if consumed_next { i += 1; }
        } else {
            eprintln!("lpmake: unexpected argument: {arg}");
            return 1;
        }
        i += 1;
    }

    let metadata_size = match metadata_size {
        Some(n) => n,
        None => { eprintln!("lpmake: metadata size required"); return 1; }
    };
    if metadata_size % 512 != 0 {
        eprintln!("lpmake: metadata size must be a multiple of 512");
        return 1;
    }
    let metadata_slots = match metadata_slots {
        Some(n) => n,
        None => { eprintln!("lpmake: metadata slots required"); return 1; }
    };
    if metadata_slots < 2 {
        eprintln!("lpmake: metadata slots must be at least 2");
        return 1;
    }
    let output = match output {
        Some(p) => p,
        None => { eprintln!("lpmake: output required"); return 1; }
    };
    let device_size = match device_size {
        Some(n) => n,
        None => { eprintln!("lpmake: device size required"); return 1; }
    };

    opts.metadata_size = metadata_size;
    opts.metadata_slots = metadata_slots;
    opts.device_size = device_size;
    opts.output = output;

    match lpmake(&opts) {
        Ok(()) => 0,
        Err(e) => { eprintln!("lpmake: {e}"); 1 }
    }
}

fn apply_named(
    name: &str, v: &str, opts: &mut LpMakeOptions,
    metadata_size: &mut Option<u32>, metadata_slots: &mut Option<u32>,
    device_size: &mut Option<u64>, output: &mut Option<PathBuf>,
) -> i32 {
    let short = match name {
        "--device-size" => 'd', "--metadata-size" => 'm', "--metadata-slots" => 's',
        "--partition" => 'p', "--image" => 'i', "--group" => 'g', "--device" => 'D',
        "--super-name" => 'n', "--block-size" => 'b', "--alignment" => 'a',
        "--alignment-offset" => 'O', "--output" => 'o', _ => return 1,
    };
    apply_short(short, v, opts, metadata_size, metadata_slots, device_size, output)
}

fn apply_short(
    c: char, v: &str, opts: &mut LpMakeOptions,
    metadata_size: &mut Option<u32>, metadata_slots: &mut Option<u32>,
    device_size: &mut Option<u64>, output: &mut Option<PathBuf>,
) -> i32 {
    match c {
        'd' => match parse_size(v) { Ok(n) => *device_size = Some(n), Err(e) => { eprintln!("lpmake: {e}"); return 1; } },
        'm' => match parse_size(v) { Ok(n) => *metadata_size = Some(n as u32), Err(e) => { eprintln!("lpmake: {e}"); return 1; } },
        's' => match v.parse::<u32>() { Ok(n) => *metadata_slots = Some(n), Err(_) => { eprintln!("lpmake: invalid metadata slots"); return 1; } },
        'p' => match parse_partition(v) { Ok(p) => opts.partitions.push(p), Err(e) => { eprintln!("lpmake: {e}"); return 1; } },
        'i' => match parse_image(v) { Ok(p) => opts.images.push(p), Err(e) => { eprintln!("lpmake: {e}"); return 1; } },
        'g' => match parse_group(v) { Ok(g) => opts.groups.push(g), Err(e) => { eprintln!("lpmake: {e}"); return 1; } },
        'D' => match parse_device(v, opts, device_size) { Ok(()) => {}, Err(e) => { eprintln!("lpmake: {e}"); return 1; } },
        'n' => opts.super_name = v.to_string(),
        'b' => match v.parse::<u32>() { Ok(n) => opts.block_size = n, Err(_) => { eprintln!("lpmake: invalid block size"); return 1; } },
        'a' => match parse_size(v) { Ok(n) => opts.alignment = n as u32, Err(e) => { eprintln!("lpmake: {e}"); return 1; } },
        'O' => match parse_size(v) { Ok(n) => opts.alignment_offset = n as u32, Err(e) => { eprintln!("lpmake: {e}"); return 1; } },
        'o' => *output = Some(PathBuf::from(v)),
        _ => return 1,
    }
    0
}

fn parse_partition(v: &str) -> Result<PartitionSpec, String> {
    let parts: Vec<&str> = v.split(':').collect();
    if parts.len() < 3 {
        return Err(format!("invalid partition spec: {v}"));
    }
    let name = parts[0].to_string();
    let attrs = parse_attrs(parts[1]);
    let size = parse_size(parts[2])?;
    let group = if parts.len() > 3 { parts[3].to_string() } else { String::new() };
    Ok(PartitionSpec { name, attributes: attrs, size, group })
}

fn parse_image(v: &str) -> Result<(String, PathBuf), String> {
    match v.split_once('=') {
        Some((n, p)) => Ok((n.to_string(), PathBuf::from(p))),
        None => Err(format!("invalid image spec: {v}")),
    }
}

fn parse_group(v: &str) -> Result<GroupSpec, String> {
    match v.split_once(':') {
        Some((n, s)) => Ok(GroupSpec { name: n.to_string(), max_size: parse_size(s)? }),
        None => Err(format!("invalid group spec: {v}")),
    }
}

fn parse_device(v: &str, opts: &mut LpMakeOptions, device_size: &mut Option<u64>) -> Result<(), String> {
    let parts: Vec<&str> = v.split(':').collect();
    if parts.len() < 2 {
        return Err(format!("invalid device spec: {v}"));
    }
    if !parts[0].is_empty() {
        opts.super_name = parts[0].to_string();
    }
    *device_size = Some(parse_size(parts[1])?);
    if parts.len() > 2 && !parts[2].is_empty() {
        opts.alignment_offset = parse_size(parts[2])? as u32;
    }
    if parts.len() > 3 && !parts[3].is_empty() {
        opts.alignment = parse_size(parts[3])? as u32;
    }
    Ok(())
}
