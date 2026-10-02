//! Every domain-separation label in format version 1.
//!
//! These strings are part of the format: changing one changes every key or ciphertext
//! derived with it. `docs/format.md` lists them, and a test checks that it lists all of them.

/// HKDF-SHA256 info: password auth key, from the Argon2id output.
pub const PASSWORD_AUTH: &str = "klenba/v1/password/auth";
/// HKDF-SHA256 info: password key-encryption key, from the Argon2id output.
pub const PASSWORD_KEK: &str = "klenba/v1/password/kek";
/// HKDF-SHA256 info: recovery auth key, from the recovery key.
pub const RECOVERY_AUTH: &str = "klenba/v1/recovery/auth";
/// HKDF-SHA256 info: recovery key-encryption key, from the recovery key.
pub const RECOVERY_KEK: &str = "klenba/v1/recovery/kek";

/// HKDF-SHA256 info: namespace content key (encrypts chunks).
pub const NAMESPACE_CONTENT: &str = "klenba/v1/namespace/content";
/// HKDF-SHA256 info: namespace metadata key (encrypts entry metadata).
pub const NAMESPACE_METADATA: &str = "klenba/v1/namespace/metadata";
/// HKDF-SHA256 info: namespace name-tag key (keys name tags).
pub const NAMESPACE_NAME_TAG: &str = "klenba/v1/namespace/name-tag";
/// HKDF-SHA256 info: namespace dedup key (keys chunk IDs, seeds the chunker).
pub const NAMESPACE_DEDUP: &str = "klenba/v1/namespace/dedup";

/// HKDF-SHA256 info: the key of a version 2 bundle's MAC, from the master key.
pub const BUNDLE_MAC: &str = "klenba/v2/bundle/mac";

/// BLAKE3 `derive_key` context: the chunker's gear table, from the dedup key.
pub const CHUNKER_GEAR: &str = "klenba v1 chunker gear table";

/// Envelope purpose label: file content chunks.
pub const ENVELOPE_CHUNK: &str = "klenba/chunk/v1";
/// Envelope purpose label: entry metadata.
pub const ENVELOPE_METADATA: &str = "klenba/meta/v1";
/// Envelope purpose label: wrapped keys.
pub const ENVELOPE_WRAP: &str = "klenba/wrap/v1";

/// All labels, for checks that must cover every one of them.
pub const ALL: &[&str] = &[
    PASSWORD_AUTH,
    PASSWORD_KEK,
    RECOVERY_AUTH,
    RECOVERY_KEK,
    NAMESPACE_CONTENT,
    NAMESPACE_METADATA,
    NAMESPACE_NAME_TAG,
    NAMESPACE_DEDUP,
    BUNDLE_MAC,
    CHUNKER_GEAR,
    ENVELOPE_CHUNK,
    ENVELOPE_METADATA,
    ENVELOPE_WRAP,
];

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    #[test]
    fn labels_are_unique() {
        let unique: HashSet<_> = super::ALL.iter().collect();
        assert_eq!(unique.len(), super::ALL.len());
    }
}
