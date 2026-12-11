use std::path::Path;

pub fn run(args: &[String]) -> i32 {
    if args.len() < 2 {
        let size = dna_core::getsize::dir_size(Path::new("."));
        println!("{}\t.", size);
        return 0;
    }
    for arg in &args[1..] {
        let size = dna_core::getsize::dir_size(Path::new(arg));
        println!("{}", size);
    }
    0
}
