use std::path::Path;

pub fn run(args: &[String]) -> i32 {
    let mut hole_mode = false;
    let mut positional: Vec<&String> = Vec::new();
    for a in &args[1..] {
        if a == "-s" {
            hole_mode = true;
        } else {
            positional.push(a);
        }
    }
    if positional.len() != 2 && positional.len() != 3 {
        eprintln!("Usage: img2simg [-s] <raw_image_file> <sparse_image_file> [<block_size>]");
        return 255;
    }
    let input = positional[0].as_str();
    let output = positional[1].as_str();
    if input == "-" {
        eprintln!("img2simg: stdin is not supported");
        return 255;
    }
    let mut block_size: u32 = 4096;
    if positional.len() == 3 {
        match positional[2].parse::<u32>() {
            Ok(v) => block_size = v,
            Err(_) => {
                eprintln!("Invalid block size");
                return 1;
            }
        }
        if block_size < 1024 || block_size % 4 != 0 {
            eprintln!("Invalid block size");
            return 1;
        }
    }
    match dna_core::sparse::img2simg(Path::new(input), Path::new(output), block_size, hole_mode) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("img2simg: {e}");
            255
        }
    }
}
