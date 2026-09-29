//! Keeps `docs/client.md` and the `klenba` binary in agreement.

use std::process::Command;

const DOC: &str = include_str!("../../../docs/client.md");

fn help(args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_klenba"))
        .args(args)
        .arg("--help")
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

/// `klenba ...` lines in the guide's ```sh blocks.
fn documented() -> Vec<Vec<String>> {
    let mut commands = Vec::new();
    let mut in_sh = false;
    for line in DOC.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_sh = trimmed == "```sh";
            continue;
        }
        if in_sh && let Some(rest) = trimmed.strip_prefix("klenba ") {
            commands.push(rest.split_whitespace().map(String::from).collect());
        }
    }
    commands
}

#[test]
fn every_documented_command_exists() {
    let commands = documented();
    assert!(commands.len() >= 9, "{commands:?}");
    let top = help(&[]);
    for args in &commands {
        let command = &args[0];
        assert!(
            top.contains(&format!("  {command} ")),
            "`klenba {command}` is not in `klenba --help`"
        );
        let sub = help(&[command.as_str()]);
        for flag in args.iter().filter(|a| a.starts_with("--")) {
            assert!(
                sub.contains(flag.as_str()),
                "`klenba {command}` has no {flag}"
            );
        }
        if command == "devices" && args.len() > 1 && !args[1].starts_with("--") {
            assert!(
                sub.contains(&format!("  {} ", args[1])),
                "`klenba devices {}` does not exist",
                args[1]
            );
        }
    }
}
