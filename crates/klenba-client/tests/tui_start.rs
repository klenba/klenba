//! `klenba tui` and its refusals: it needs a terminal and a signed-in account, and
//! changes nothing before it has both.

use std::process::{Command, Stdio};

use klenba_client::config::Paths;
use klenba_client::tui::check_start;
use klenba_client::{ErrorKind, Result};

fn paths(home: &tempfile::TempDir) -> Paths {
    Paths {
        config_dir: home.path().into(),
        data_dir: home.path().into(),
    }
}

#[test]
fn a_script_is_told_to_use_the_commands() {
    let home = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_klenba"))
        .arg("tui")
        .env("KLENBA_HOME", home.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(ErrorKind::Usage.exit_code().into()));
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("needs a terminal"), "{said}");
    assert!(said.contains("klenba history"), "{said}");
    assert_eq!(
        std::fs::read_dir(home.path()).unwrap().count(),
        0,
        "nothing was written"
    );
}

#[test]
fn at_a_terminal_but_not_signed_in() {
    let home = tempfile::tempdir().unwrap();
    let got: Result<_> = check_start(&paths(&home), true);
    assert_eq!(got.unwrap_err().kind, ErrorKind::NotSignedIn);
}

#[test]
fn not_at_a_terminal_is_refused_first() {
    let home = tempfile::tempdir().unwrap();
    let got: Result<_> = check_start(&paths(&home), false);
    assert_eq!(got.unwrap_err().kind, ErrorKind::Usage);
}
