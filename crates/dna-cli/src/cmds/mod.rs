pub mod zstd;
pub mod unzip;
pub mod gettype;
pub mod getsize;
pub mod fspatch;
pub mod extract;
pub mod repack_boot;
pub mod sdat2img;
pub mod dat_br;
pub mod mke2fs;
pub mod resize2fs;
pub mod mkerofs;
pub mod erofs_check;
pub mod lpunpack;
pub mod lpmake;
pub mod img2simg;
pub mod simg2img;
pub mod payload;
pub mod payloadpack;
pub mod packproj;
pub mod mksuper;
pub mod lpdump;

/// All subcommand names, in the order shown by `--help`.
/// Keep in sync with `crates/dna-jni/src/lib.rs` (`TOOLS`).
#[allow(dead_code)]
pub const TOOLS: &[&str] = &[
    "zstd",
    "unzip",
    "gettype",
    "getsize",
    "fspatch",
    "extract",
    "repack_boot",
    "sdat2img",
    "dat_br",
    "mke2fs",
    "resize2fs",
    "mkerofs",
    "erofs-check",
    "lpunpack",
    "lpmake",
    "img2simg",
    "simg2img",
    "payload",
    "payloadpack",
    "packproj",
    "mksuper",
    "lpdump",
];

#[allow(dead_code)]
pub fn tool_names() -> &'static [&'static str] {
    TOOLS
}

#[allow(dead_code)]
pub fn is_tool(name: &str) -> bool {
    TOOLS.contains(&name)
}

#[allow(dead_code)]
pub fn usage() -> String {
    let mut s = String::from("dna - Android image toolkit\n\nusage: dna <command> [options]\n\ncommands:\n");
    for t in TOOLS {
        s.push_str(&format!("  {t}\n"));
    }
    s
}

/// Central dispatch shared by the binary and (conceptually) the JNI layer.
/// `args[0]` is the subcommand name, exactly like C `argv` after the
/// program name. Returns the subcommand's exit code.
#[allow(dead_code)]
pub fn dispatch(args: &[String]) -> i32 {
    if args.is_empty() {
        eprint!("{}", usage());
        return 1;
    }
    match args[0].as_str() {
        "zstd" => zstd::run(args),
        "unzip" => unzip::run(args),
        "gettype" => gettype::run(args),
        "getsize" => getsize::run(args),
        "fspatch" => fspatch::run(args),
        "extract" => extract::run(args),
        "repack_boot" => repack_boot::run(args),
        "sdat2img" => sdat2img::run(args),
        "dat_br" => dat_br::run(args),
        "mke2fs" => mke2fs::run(args),
        "resize2fs" => resize2fs::run(args),
        "mkerofs" => mkerofs::run(args),
        "erofs-check" => erofs_check::run(args),
        "lpunpack" => lpunpack::run(args),
        "lpmake" => lpmake::run(args),
        "img2simg" => img2simg::run(args),
        "simg2img" => simg2img::run(args),
        "payload" => payload::run(args),
        "payloadpack" => payloadpack::run(args),
        "packproj" => packproj::run(args),
        "mksuper" => mksuper::run(args),
        "lpdump" => lpdump::run(args),
        "-h" | "--help" | "help" => {
            eprint!("{}", usage());
            0
        }
        other => {
            eprintln!("dna: unknown command '{other}'");
            eprint!("{}", usage());
            1
        }
    }
}

/// Dispatch with coarse 0..100 progress reporting (0 before, 100 after).
/// Per-line log streaming is handled by the JNI layer in dna-jni, which
/// dispatches through dna-core directly so it can emit log/progress
/// events and honour cancellation without capturing stdout.
#[allow(dead_code)]
pub fn dispatch_with_progress<F: FnMut(u8)>(args: &[String], mut progress: F) -> i32 {
    progress(0);
    let code = dispatch(args);
    progress(100);
    code
}
