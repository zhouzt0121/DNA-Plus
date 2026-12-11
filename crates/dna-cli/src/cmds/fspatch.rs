use std::path::Path;

pub fn run(args: &[String]) -> i32 {
    if args.len() != 3 {
        eprintln!("Usage: fspatch <dirpath> <fs_config>");
        return 1;
    }
    match dna_core::fspatch::fspatch(Path::new(&args[1]), Path::new(&args[2])) {
        Ok(_) => 0,
        Err(_) => 1,
    }
}
