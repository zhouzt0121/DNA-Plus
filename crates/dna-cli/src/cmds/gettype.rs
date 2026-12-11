use std::path::Path;

pub fn run(args: &[String]) -> i32 {
    if args.len() < 2 {
        eprintln!("usage: gettype <file>");
        return 1;
    }
    let file = &args[1];
    match dna_core::gettype::gettype(Path::new(file)) {
        Ok(name) => {
            println!("{}", name);
            0
        }
        Err(_) => {
            eprintln!("cannot read {}", file);
            1
        }
    }
}
