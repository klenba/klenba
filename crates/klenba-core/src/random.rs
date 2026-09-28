//! The single source of randomness for keys, IDs and nonces.

/// Fills `buf` from the operating system's secure random number generator.
///
/// # Panics
///
/// If the operating system generator fails. There is no safe way to continue creating
/// keys or nonces without it, and on supported platforms it does not fail in practice.
pub(crate) fn fill(buf: &mut [u8]) {
    getrandom::fill(buf).expect("operating system random number generator failed");
}

pub(crate) fn array<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    fill(&mut out);
    out
}
