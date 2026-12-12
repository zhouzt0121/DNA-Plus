use std::path::Path;

fn print_usage() {
    eprintln!("Usage: dna resize2fs [-M] [-f] [size] <image>");
    eprintln!("  -M        shrink to minimum size");
    eprintln!("  size      target size: blocks, or bytes with K/M/G suffix");
}

fn parse_size_blocks(s: &str, block_size: u64) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    let last = s.chars().last().unwrap();
    if last.is_ascii_alphabetic() {
        let mult: u64 = match last {
            'K' | 'k' => 1024,
            'M' | 'm' => 1024 * 1024,
            'G' | 'g' => 1024 * 1024 * 1024,
            'T' | 't' => 1024 * 1024 * 1024 * 1024,
            _ => return None,
        };
        let num: u64 = s[..s.len() - 1].parse().ok()?;
        let bytes = num.checked_mul(mult)?;
        Some(bytes.div_ceil(block_size))
    } else {
        let num: u64 = s.parse().ok()?;
        Some(num)
    }
}

pub fn run(args: &[String]) -> i32 {
    let mut minimum = false;
    let mut positional: Vec<String> = Vec::new();
    for a in &args[1..] {
        match a.as_str() {
            "-M" => minimum = true,
            "-f" => {}
            "-h" | "--help" | "help" => {
                print_usage();
                return 0;
            }
            s if s.starts_with('-') => {
                eprintln!("resize2fs: unknown option {}", s);
                print_usage();
                return 1;
            }
            s => positional.push(s.to_string()),
        }
    }
    if positional.is_empty() || positional.len() > 2 {
        print_usage();
        return 1;
    }
    let image = positional.last().unwrap().clone();
    let size_str: Option<String> = if positional.len() == 2 {
        Some(positional[0].clone())
    } else {
        None
    };
    if minimum && size_str.is_some() {
        eprintln!("resize2fs: -M cannot be combined with an explicit size");
        return 1;
    }
    if !minimum && size_str.is_none() {
        print_usage();
        return 1;
    }
    let target: Option<u64> = if minimum {
        None
    } else {
        let reader = match dna_core::ext4::reader::Ext4Reader::open(Path::new(&image)) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("resize2fs: {}: {}", image, e);
                return 1;
            }
        };
        let bs = reader.block_size() as u64;
        drop(reader);
        match parse_size_blocks(size_str.as_deref().unwrap(), bs) {
            Some(n) => Some(n),
            None => {
                eprintln!("resize2fs: bad size {}", size_str.as_deref().unwrap());
                return 1;
            }
        }
    };
    match dna_core::ext4::resize::shrink(Path::new(&image), target) {
        Ok(_) => 0,
        Err(e) => {
            eprintln!("resize2fs: {}: {}", image, e);
            1
        }
    }
}
