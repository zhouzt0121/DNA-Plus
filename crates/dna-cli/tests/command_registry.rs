use std::process::{Command, Output};

fn run_dna(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dna"))
        .args(args)
        .output()
        .expect("run dna CLI")
}

#[test]
fn help_lists_packproj_mksuper_and_lpdump() {
    let output = run_dna(&["--help"]);
    assert!(output.status.success());

    let stdout = String::from_utf8(output.stdout).expect("help output is UTF-8");
    for command in ["packproj", "mksuper", "lpdump"] {
        assert!(
            stdout.contains(command),
            "help is missing {command}: {stdout}"
        );
    }
}

#[test]
fn new_commands_reach_their_argument_handlers() {
    for (command, expected_usage) in [
        ("packproj", "用法: dna packproj"),
        ("mksuper", "用法: dna mksuper"),
        ("lpdump", "用法: dna lpdump"),
    ] {
        let output = run_dna(&[command]);
        assert!(
            !output.status.success(),
            "{command} without arguments should fail"
        );

        let stderr = String::from_utf8(output.stderr).expect("error output is UTF-8");
        assert!(
            stderr.contains(expected_usage),
            "{command} did not reach its own argument handler: {stderr}"
        );
    }
}
