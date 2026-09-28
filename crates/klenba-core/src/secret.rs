use std::fmt;

use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::random;

/// 32 bytes of secret key material. Erased from memory on drop and never printed.
///
/// Deliberately has no `PartialEq`: comparing secrets is a timing side channel waiting
/// to happen, and nothing in the format needs it.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub(crate) struct Secret32([u8; 32]);

impl Secret32 {
    pub(crate) fn zeroed() -> Self {
        Self([0; 32])
    }

    pub(crate) fn random() -> Self {
        let mut secret = Self::zeroed();
        random::fill(&mut secret.0);
        secret
    }

    /// Copies secret bytes from a slice, which must be exactly 32 bytes long.
    pub(crate) fn from_slice(bytes: &[u8]) -> Option<Self> {
        let mut secret = Self::zeroed();
        if bytes.len() != secret.0.len() {
            return None;
        }
        secret.0.copy_from_slice(bytes);
        Some(secret)
    }

    pub(crate) fn expose(&self) -> &[u8; 32] {
        &self.0
    }

    pub(crate) fn expose_mut(&mut self) -> &mut [u8; 32] {
        &mut self.0
    }
}

impl fmt::Debug for Secret32 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_hides_the_bytes() {
        let secret = Secret32::from_slice(&[0x5a; 32]).unwrap();
        let printed = format!("{secret:?} {secret:#?}");
        assert_eq!(printed, "<redacted> <redacted>");
        assert!(!printed.contains("5a") && !printed.contains("90"));
    }

    #[test]
    fn from_slice_requires_32_bytes() {
        assert!(Secret32::from_slice(&[0; 31]).is_none());
        assert!(Secret32::from_slice(&[0; 33]).is_none());
    }
}
