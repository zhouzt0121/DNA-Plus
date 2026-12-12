use std::path::PathBuf;

use dna_core::sdat2img::{convert_dat_br, default_output, sdat2img};

fn print_usage() {
    eprint!(
        "Usage: sdat2img <transfer.list[.br]> <new.dat[.br]> [output.img]\n\
         \x20      sdat2img <new.dat[.br]> [output.img]\n\
         \x20      dat-br <new.dat.br> [output.img]\n\
         \n\
         \x20      -o <output.img> | --output <output.img>\n\
         \n\
         With a single .dat/.dat.br argument the sibling transfer.list\n\
         (plain or .br) is located automatically and the output defaults\n\
         to the corresponding .img file.\n"
    );
}

pub fn run(args: &[String]) -> i32 {
    // args[0] is the subcommand name per the CLI contract; tolerate
    // being called without it as well.
    let mut start = 0usize;
    if !args.is_empty()
        && matches!(
            args[0].as_str(),
            "sdat2img" | "dat-br" | "dat_br" | "datbr"
        )
    {
        start = 1;
    }
    let raw: &[String] = if start <= args.len() {
        &args[start..]
    } else {
        &[]
    };

    let mut output: Option<PathBuf> = None;
    let mut positionals: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < raw.len() {
        let a = &raw[i];
        if a == "-h" || a == "--help" {
            print_usage();
            return 0;
        } else if a == "-o" || a == "--output" {
            if i + 1 >= raw.len() {
                eprintln!("sdat2img: missing argument for {}", a);
                print_usage();
                return 1;
            }
            output = Some(PathBuf::from(&raw[i + 1]));
            i += 2;
            continue;
        } else if let Some(v) = a.strip_prefix("--output=") {
            output = Some(PathBuf::from(v));
        } else if a.starts_with("-o") && a.len() > 2 {
            output = Some(PathBuf::from(&a[2..]));
        } else if a.starts_with('-') && a.len() > 1 {
            eprintln!("sdat2img: unknown option {}", a);
            print_usage();
            return 1;
        } else {
            positionals.push(a.clone());
        }
        i += 1;
    }

    match positionals.len() {
        0 => {
            eprintln!("sdat2img: missing arguments");
            print_usage();
            1
        }
        1 => {
            let input = PathBuf::from(&positionals[0]);
            let s = input.to_string_lossy().into_owned();
            if s.contains("transfer.list") {
                eprintln!(
                    "sdat2img: transfer.list given without new.dat: {}",
                    s
                );
                print_usage();
                return 1;
            }
            match convert_dat_br(&input, output.as_deref()) {
                Ok(_) => 0,
                Err(e) => {
                    eprintln!("sdat2img: {}", e);
                    1
                }
            }
        }
        2 => {
            let first = PathBuf::from(&positionals[0]);
            let second = PathBuf::from(&positionals[1]);
            let first_s = first.to_string_lossy().into_owned();
            let second_s = second.to_string_lossy().into_owned();
            let first_is_tl = first_s.contains("transfer.list");
            let second_is_tl = second_s.contains("transfer.list");
            let first_is_dat = first_s.contains(".dat") || first_s.ends_with(".br");
            let second_is_dat = second_s.contains(".dat");

            if second_is_tl && !first_is_tl {
                // Swapped order: <new.dat[.br]> <transfer.list[.br]>
                let out = output.unwrap_or_else(|| default_output(&first));
                match sdat2img(&second, &first, &out) {
                    Ok(()) => 0,
                    Err(e) => {
                        eprintln!("sdat2img: {}", e);
                        1
                    }
                }
            } else if !first_is_tl
                && first_is_dat
                && !second_is_tl
                && !second_is_dat
                && (second_s.ends_with(".img") || !second.exists())
            {
                // <new.dat[.br]> <output.img>
                let out = output.unwrap_or(second);
                match convert_dat_br(&first, Some(&out)) {
                    Ok(_) => 0,
                    Err(e) => {
                        eprintln!("sdat2img: {}", e);
                        1
                    }
                }
            } else {
                // Traditional order: <transfer.list[.br]> <new.dat[.br]>
                let out = output.unwrap_or_else(|| default_output(&second));
                match sdat2img(&first, &second, &out) {
                    Ok(()) => 0,
                    Err(e) => {
                        eprintln!("sdat2img: {}", e);
                        1
                    }
                }
            }
        }
        3 => {
            if output.is_some() {
                eprintln!("sdat2img: output given both positionally and via -o");
                print_usage();
                return 1;
            }
            let tl = PathBuf::from(&positionals[0]);
            let dat = PathBuf::from(&positionals[1]);
            let out = PathBuf::from(&positionals[2]);
            match sdat2img(&tl, &dat, &out) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("sdat2img: {}", e);
                    1
                }
            }
        }
        _ => {
            eprintln!("sdat2img: too many arguments");
            print_usage();
            1
        }
    }
}
