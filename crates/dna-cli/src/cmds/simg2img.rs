use std::path::PathBuf;

pub fn run(args: &[String]) -> i32 {
    if args.len() < 3 {
        eprintln!("Usage: simg2img <sparse_image_files> <raw_image_file>");
        return 255;
    }
    let out = &args[args.len() - 1];
    let mut inputs: Vec<PathBuf> = Vec::new();
    for part in &args[1..args.len() - 1] {
        for piece in part.split(',') {
            if !piece.is_empty() {
                inputs.push(PathBuf::from(piece));
            }
        }
    }
    if inputs.is_empty() {
        eprintln!("Usage: simg2img <sparse_image_files> <raw_image_file>");
        return 255;
    }
    match dna_core::sparse::simg2img(&inputs, std::path::Path::new(out)) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("simg2img: {e}");
            255
        }
    }
}
