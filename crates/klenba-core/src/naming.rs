//! Name validation, normalization and name tags.
//!
//! Validation guarantees every synced name can exist on Linux, macOS and Windows.
//! Normalization (NFC, then Unicode default full case folding) makes names that the
//! platforms would treat as the same file compare equal. Name tags let the server
//! enforce one name per folder without learning any names.

use std::fmt;

use unicode_normalization::UnicodeNormalization;

use crate::keys::NamespaceKeys;
use crate::{EntryId, NameTag};

/// The longest name allowed, in UTF-8 bytes.
pub const MAX_NAME_BYTES: usize = 255;

/// Characters no name may contain.
pub const FORBIDDEN_CHARACTERS: &[char] = &['/', '\\', '\0', '<', '>', ':', '"', '|', '?', '*'];

/// Windows device names, refused with or without an extension, in any case.
pub const RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Why a name was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameError {
    Empty,
    /// `.` and `..` refer to folders, not entries.
    DotOrDotDot,
    TooLong {
        bytes: usize,
    },
    ForbiddenCharacter(char),
    ControlCharacter(char),
    TrailingSpaceOrDot,
    ReservedName,
}

impl fmt::Display for NameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NameError::Empty => f.write_str("name is empty"),
            NameError::DotOrDotDot => f.write_str("`.` and `..` are not valid names"),
            NameError::TooLong { bytes } => {
                write!(f, "name is {bytes} bytes; the limit is {MAX_NAME_BYTES}")
            }
            NameError::ForbiddenCharacter(c) => {
                write!(f, "name contains forbidden character {c:?}")
            }
            NameError::ControlCharacter(c) => {
                write!(f, "name contains control character U+{:04X}", u32::from(*c))
            }
            NameError::TrailingSpaceOrDot => f.write_str("name ends with a space or a dot"),
            NameError::ReservedName => f.write_str("name is reserved on Windows"),
        }
    }
}

impl std::error::Error for NameError {}

/// Checks that a name can be synced to every supported platform.
pub fn validate(name: &str) -> Result<(), NameError> {
    if name.is_empty() {
        return Err(NameError::Empty);
    }
    if name == "." || name == ".." {
        return Err(NameError::DotOrDotDot);
    }
    if name.len() > MAX_NAME_BYTES {
        return Err(NameError::TooLong { bytes: name.len() });
    }
    for c in name.chars() {
        if FORBIDDEN_CHARACTERS.contains(&c) {
            return Err(NameError::ForbiddenCharacter(c));
        }
        if c.is_control() {
            return Err(NameError::ControlCharacter(c));
        }
    }
    if name.ends_with(' ') || name.ends_with('.') {
        return Err(NameError::TrailingSpaceOrDot);
    }
    let stem = name.split('.').next().unwrap_or(name);
    if RESERVED_NAMES.iter().any(|r| r.eq_ignore_ascii_case(stem)) {
        return Err(NameError::ReservedName);
    }
    Ok(())
}

/// The form names are compared in: Unicode NFC, then default full case folding.
pub fn normalize(name: &str) -> String {
    let nfc: String = name.nfc().collect();
    caseless::default_case_fold_str(&nfc)
}

/// Keyed BLAKE3 of the parent's entry ID followed by the normalized name.
///
/// Equal for names the platforms treat as the same in the same folder; unrelated
/// otherwise, including across folders and namespaces.
pub fn name_tag(keys: &NamespaceKeys, parent: EntryId, name: &str) -> NameTag {
    let mut hasher = blake3::Hasher::new_keyed(keys.name_tag.expose());
    hasher.update(parent.as_bytes());
    hasher.update(normalize(name).as_bytes());
    NameTag::from_bytes(*hasher.finalize().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::namespace::tests::test_keys;

    #[test]
    fn ordinary_names_are_accepted() {
        for name in [
            "report final.pdf",
            ".bashrc",
            "\u{65e5}\u{672c}\u{8a9e}.txt",
            "caf\u{e9}",
            "a",
            "CONSOLE.txt",
            "com10",
            "x.CON",
            &"n".repeat(255),
        ] {
            assert_eq!(validate(name), Ok(()), "{name}");
        }
    }

    #[test]
    fn refused_names_report_the_rule() {
        let cases: &[(&str, NameError)] = &[
            ("", NameError::Empty),
            (".", NameError::DotOrDotDot),
            ("..", NameError::DotOrDotDot),
            ("notes:v2.txt", NameError::ForbiddenCharacter(':')),
            ("a?b", NameError::ForbiddenCharacter('?')),
            ("a/b", NameError::ForbiddenCharacter('/')),
            ("a\\b", NameError::ForbiddenCharacter('\\')),
            ("a\0b", NameError::ForbiddenCharacter('\0')),
            ("<>", NameError::ForbiddenCharacter('<')),
            ("say \"hi\"", NameError::ForbiddenCharacter('"')),
            ("a|b", NameError::ForbiddenCharacter('|')),
            ("*", NameError::ForbiddenCharacter('*')),
            ("tab\there", NameError::ControlCharacter('\t')),
            ("bell\u{7}", NameError::ControlCharacter('\u{7}')),
            ("c1\u{85}", NameError::ControlCharacter('\u{85}')),
            ("draft.", NameError::TrailingSpaceOrDot),
            ("draft ", NameError::TrailingSpaceOrDot),
            ("CON", NameError::ReservedName),
            ("nul.txt", NameError::ReservedName),
            ("Com1.log", NameError::ReservedName),
            ("lpt9", NameError::ReservedName),
            ("aux.tar.gz", NameError::ReservedName),
        ];
        for (name, expected) in cases {
            assert_eq!(validate(name).as_ref(), Err(expected), "{name:?}");
        }
        let long = "n".repeat(256);
        assert_eq!(validate(&long), Err(NameError::TooLong { bytes: 256 }));
        // The limit is bytes, not characters: 128 two-byte characters is too long.
        let wide = "\u{e9}".repeat(128);
        assert_eq!(validate(&wide), Err(NameError::TooLong { bytes: 256 }));
    }

    #[test]
    fn composed_and_decomposed_forms_match() {
        assert_eq!(normalize("caf\u{e9}"), normalize("cafe\u{301}"));
    }

    #[test]
    fn case_variants_match() {
        assert_eq!(normalize("README.md"), normalize("readme.md"));
        // Full folding: sharp s folds to "ss".
        assert_eq!(normalize("Stra\u{df}e"), normalize("STRASSE"));
        assert_eq!(
            normalize("\u{391}\u{3b8}\u{3ae}\u{3bd}\u{3b1}"),
            normalize("\u{3b1}\u{3b8}\u{3ae}\u{3bd}\u{3b1}")
        );
    }

    #[test]
    fn name_tags() {
        let keys = test_keys();
        let folder = EntryId::random();
        assert_eq!(
            name_tag(&keys, folder, "Notes.txt"),
            name_tag(&keys, folder, "notes.txt")
        );
        assert_eq!(
            name_tag(&keys, folder, "caf\u{e9}"),
            name_tag(&keys, folder, "CAFE\u{301}")
        );
        assert_ne!(
            name_tag(&keys, folder, "a.txt"),
            name_tag(&keys, folder, "b.txt")
        );
        assert_ne!(
            name_tag(&keys, folder, "a.txt"),
            name_tag(&keys, EntryId::random(), "a.txt")
        );
        let other = test_keys();
        assert_ne!(
            name_tag(&keys, EntryId::ROOT, "a.txt"),
            name_tag(&other, EntryId::ROOT, "a.txt")
        );
    }

    #[test]
    fn error_messages() {
        assert_eq!(
            NameError::ControlCharacter('\t').to_string(),
            "name contains control character U+0009"
        );
        assert_eq!(
            NameError::TooLong { bytes: 300 }.to_string(),
            "name is 300 bytes; the limit is 255"
        );
    }
}
