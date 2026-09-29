//! Keeps `docs/format.md` and the code in agreement.

use klenba_core::chunking::{AVG_CHUNK, MAX_CHUNK, MIN_CHUNK, NORMALIZATION};
use klenba_core::envelope::{
    ALG_XCHACHA20_POLY1305, HEADER_LEN, NONCE_LEN, OVERHEAD, TAG_LEN, VERSION_1, parse_header,
};
use klenba_core::keys::{Argon2Params, SALT_LEN, WORD_COUNT};
use klenba_core::naming::{FORBIDDEN_CHARACTERS, MAX_NAME_BYTES, RESERVED_NAMES, validate};
use klenba_core::{KeyId, labels};

const DOC: &str = include_str!("../../../docs/format.md");

fn assert_documented(text: &str) {
    assert!(
        DOC.contains(text),
        "docs/format.md does not contain {text:?}"
    );
}

#[test]
fn every_label_is_documented() {
    for label in labels::ALL {
        let quoted = DOC.contains(&format!("\"{label}\"")) || DOC.contains(&format!("`{label}`"));
        assert!(quoted, "docs/format.md does not list the label {label:?}");
    }
}

#[test]
fn envelope_layout_matches_a_hand_built_envelope() {
    assert_documented("0       1       version      0x01");
    assert_documented("1       1       algorithm    0x01 = XChaCha20-Poly1305");
    assert_documented("2       16      key_id");
    assert_documented("18      24      nonce");
    assert_documented("42      n + 16  ciphertext || tag");
    assert_documented(&format!("exactly **{OVERHEAD} bytes**"));
    assert_eq!((HEADER_LEN, NONCE_LEN, TAG_LEN, OVERHEAD), (42, 24, 16, 58));

    let key_id: [u8; 16] = std::array::from_fn(|i| i as u8);
    let mut envelope = vec![0x01, 0x01];
    envelope.extend_from_slice(&key_id);
    envelope.extend_from_slice(&[0xee; 24]);
    envelope.extend_from_slice(&[0x00; 16]);
    let header = parse_header(&envelope).unwrap();
    assert_eq!(header.version, VERSION_1);
    assert_eq!(header.algorithm, ALG_XCHACHA20_POLY1305);
    assert_eq!(header.key_id, KeyId::from_bytes(key_id));
}

#[test]
fn argon2_parameters_are_documented() {
    let (d, m) = (Argon2Params::DEFAULT, Argon2Params::MINIMUM);
    assert_documented(&format!(
        "| Memory | {} KiB (64 MiB) | {} KiB (19 MiB) |",
        d.memory_kib, m.memory_kib
    ));
    assert_documented(&format!(
        "| Iterations | {} | {} |",
        d.iterations, m.iterations
    ));
    assert_documented(&format!(
        "| Parallelism | {} | {} |",
        d.parallelism, m.parallelism
    ));
    assert_documented(&format!("a {SALT_LEN}-byte random salt"));
    assert_documented(&format!("**{WORD_COUNT} words**"));
}

#[test]
fn chunking_parameters_are_documented() {
    assert_documented(&format!("| Minimum chunk | {MIN_CHUNK} bytes (512 KiB) |"));
    assert_documented(&format!("| Average chunk | {AVG_CHUNK} bytes (2 MiB) |"));
    assert_documented(&format!("| Maximum chunk | {MAX_CHUNK} bytes (8 MiB) |"));
    let avg_bits = AVG_CHUNK.trailing_zeros();
    assert_documented(&format!("top {} bits set", avg_bits + NORMALIZATION));
    assert_documented(&format!("top {} bits set", avg_bits - NORMALIZATION));
    assert_documented(&format!("(level {NORMALIZATION})"));
}

#[test]
fn name_rules_are_documented() {
    assert_documented(&format!("longer than {MAX_NAME_BYTES} bytes of UTF-8"));
    for c in FORBIDDEN_CHARACTERS.iter().filter(|&&c| c != '\0') {
        assert_documented(&format!("`{c}`"));
    }
    assert_documented("NUL");

    let mut documented: Vec<String> = ["CON", "PRN", "AUX", "NUL"].map(String::from).to_vec();
    for prefix in ["COM", "LPT"] {
        documented.extend((1..=9).map(|n| format!("{prefix}{n}")));
    }
    assert_eq!(RESERVED_NAMES, documented);
    for item in [
        "`CON`",
        "`PRN`",
        "`AUX`",
        "`NUL`",
        "`COM1` to `COM9`",
        "`LPT1` to `LPT9`",
    ] {
        assert_documented(item);
    }

    // The examples the document gives.
    for refused in ["nul.txt", "aux.tar.gz", ".", "..", "", "draft.", "draft "] {
        assert!(validate(refused).is_err(), "{refused:?}");
    }
    for accepted in ["CONSOLE.txt", "x.CON"] {
        assert!(validate(accepted).is_ok(), "{accepted:?}");
    }
}

#[test]
fn test_vectors_are_referenced() {
    assert_documented("crates/klenba-core/vectors/format-v1.json");
}

#[test]
fn threat_model_says_the_server_sees_entry_kinds() {
    assert_documented("| Which entries are folders and which are files | |");
    assert_documented("clients reject an entry whose two kinds differ");
}
