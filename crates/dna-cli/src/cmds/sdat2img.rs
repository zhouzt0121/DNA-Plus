use std::io::Write;
use std::path::{Path, PathBuf};

use dna_core::sdat2img::{
    default_output, parse_transfer_list, sdat2img_with_stats, BLOCK_SIZE,
};

fn show_help(exe: &str) {
    print!(
        "\nsdat2img\n\nUsage:\n\n  {} <transfer.list> <input.new.dat[.br]> <output.img>\n\n  transfer.list      transfer list produced by img2sdat\n  input.new.dat      plain sparse data file\n  input.new.dat.br   Brotli-compressed sparse data file\n  output.img         output raw image (default: derived from input)\n\n Brotli input is auto-detected by the .br extension.\n\n",
        exe
    );
    let _ = std::io::stdout().flush();
}

fn segment_count(input: &Path) -> usize {
    let mut count = 0usize;
    if input.exists() {
        count += 1;
    }
    for n in 1..=99u32 {
        let part = PathBuf::from(format!("{}.{}", input.display(), n));
        if !part.exists() {
            break;
        }
        count += 1;
    }
    if count == 0 {
        count = 1;
    }
    count
}

pub fn run(args: &[String]) -> i32 {
    if args.len() < 3 || args.len() > 4 {
        let exe = args.first().map(|s| s.as_str()).unwrap_or("sdat2img");
        show_help(exe);
        return 1;
    }

    let transfer_path = PathBuf::from(&args[1]);
    let input_path = PathBuf::from(&args[2]);
    let output_path: PathBuf = if args.len() == 4 {
        PathBuf::from(&args[3])
    } else {
        default_output(&input_path)
    };

    print!(
        "  Transfer : {}\n  Input    : {}\n  Output   : {}\n\n",
        transfer_path.display(),
        input_path.display(),
        output_path.display()
    );
    let _ = std::io::stdout().flush();

    // Parse transfer list (for header info / early errors, as in reference).
    let text = match std::fs::read_to_string(&transfer_path) {
        Ok(t) => t,
        Err(_) => {
            eprintln!(
                "Error: Cannot open transfer.list: {}",
                transfer_path.display()
            );
            return 1;
        }
    };
    let tl = match parse_transfer_list(&text) {
        Ok(tl) => tl,
        Err(e) => {
            eprintln!("Error: {}", e);
            return 1;
        }
    };

    if tl.new_ranges.is_empty() {
        eprintln!("Error: transfer list contains no 'new' ranges");
        return 1;
    }

    let mut max_end: u64 = tl.total_blocks;
    for &(_, end) in tl
        .new_ranges
        .iter()
        .chain(tl.erase_ranges.iter())
        .chain(tl.zero_ranges.iter())
    {
        if end > max_end {
            max_end = end;
        }
    }
    let img_size = max_end * BLOCK_SIZE;
    let range_count = tl.new_ranges.len();

    print!(
        "  Blocks   : {}\n  Ranges   : {}\n  Img size : {} bytes\n\n",
        tl.total_blocks, range_count, img_size
    );
    let _ = std::io::stdout().flush();

    if output_path.exists() {
        eprintln!(
            "Error: output file already exists: {}",
            output_path.display()
        );
        eprintln!("       Remove it, rename it, or pass a different path.");
        return 1;
    }

    let parts = segment_count(&input_path);
    if parts > 1 {
        println!(
            "  Input    : {} segments (streaming merge, no temp file)",
            parts
        );
    }

    let is_brotli = input_path.to_string_lossy().ends_with(".br");
    if is_brotli {
        println!("  Mode     : Brotli decompress (streaming)");
    } else {
        println!("  Mode     : plain copy");
    }
    let _ = std::io::stdout().flush();

    match sdat2img_with_stats(&transfer_path, &input_path, &output_path) {
        Ok(stats) => {
            if is_brotli {
                print!("\r {}/{} ranges written\n", range_count, range_count);
            } else {
                print!("\r {} blocks written\n", stats.blocks_written);
            }
            print!("\nDone \u{2192} {}\n", output_path.display());
            let _ = std::io::stdout().flush();
            0
        }
        Err(e) => {
            eprintln!("\nError: {}", e);
            1
        }
    }
}
