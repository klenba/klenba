//! Keeps klenba-core's direct dependencies to the reviewed list in its README.

const REVIEWED: &[&str] = &[
    "argon2",
    "bip39",
    "blake3",
    "caseless",
    "chacha20poly1305",
    "getrandom",
    "hkdf",
    "sha2",
    "unicode-normalization",
    "x25519-dalek",
    "zeroize",
];

fn direct_dependencies() -> Vec<String> {
    let manifest = include_str!("../Cargo.toml");
    let mut in_dependencies = false;
    let mut names = Vec::new();
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_dependencies = line == "[dependencies]";
            continue;
        }
        if in_dependencies && let Some((name, _)) = line.split_once('=') {
            names.push(name.trim().to_owned());
        }
    }
    names
}

#[test]
fn every_dependency_is_reviewed() {
    let dependencies = direct_dependencies();
    assert!(!dependencies.is_empty(), "failed to read [dependencies]");
    for name in &dependencies {
        assert!(
            REVIEWED.contains(&name.as_str()),
            "`{name}` is not in the reviewed list; review it in crates/klenba-core/README.md \
             and add it to REVIEWED"
        );
    }
}

#[test]
fn the_readme_reviews_every_dependency() {
    let readme = include_str!("../README.md");
    for name in REVIEWED {
        assert!(
            readme.contains(&format!("| `{name}` |")),
            "`{name}` is missing from the README's dependency review"
        );
    }
}
