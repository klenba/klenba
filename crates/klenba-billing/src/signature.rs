//! Paddle's webhook signature (task 4.2, <https://developer.paddle.com/webhooks/signature-verification>).
//! Every webhook carries `Paddle-Signature: ts=<unix seconds>;h1=<hex>`, where `h1` is
//! the HMAC-SHA256, keyed with the notification destination's secret, of `<ts>:<body>`
//! with the body exactly as received. Nothing in a request is trusted until this passes.

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

/// How far the signed time may be from ours, either way. Paddle's own libraries accept
/// 5 seconds; this is wider because nothing here depends on the time being fresh: a replayed
/// event changes nothing, since the subscription's state is fetched from Paddle (D3) and
/// each effect happens once. It only keeps very old captures out.
pub const TOLERANCE: i64 = 5 * 60;

/// Why a request was turned away. For the log, never for the sender: the answer to every
/// one of them is the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejected {
    /// No `Paddle-Signature` header.
    Missing,
    /// A header that is not `ts=…;h1=…`.
    Malformed,
    /// No `h1` matches the body and the secret.
    Mismatch,
    /// Signed correctly, at a time too far from now.
    Stale,
}

/// Checks `header` (the value of `Paddle-Signature`, if any) against `body` and `secret`.
/// `now` is unix seconds.
///
/// When Paddle rotates a secret the header may carry more than one `h1`; any that matches
/// is enough.
pub fn verify(secret: &str, header: Option<&str>, body: &[u8], now: i64) -> Result<(), Rejected> {
    let header = header.ok_or(Rejected::Missing)?;
    let mut time = None;
    let mut signatures = Vec::new();
    for part in header.split(';') {
        match part.trim().split_once('=') {
            Some(("ts", value)) => time = Some(value.trim()),
            Some(("h1", value)) => signatures.push(value.trim()),
            _ => {}
        }
    }
    let time = time.ok_or(Rejected::Malformed)?;
    let signed_at: i64 = time.parse().map_err(|_| Rejected::Malformed)?;
    let candidates: Vec<Vec<u8>> = signatures.iter().filter_map(|s| from_hex(s)).collect();
    if candidates.is_empty() {
        return Err(Rejected::Malformed);
    }

    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret.as_bytes())
        .map_err(|_| Rejected::Mismatch)?;
    mac.update(time.as_bytes());
    mac.update(b":");
    mac.update(body);
    // The header's own text of the time is what was signed, not its parsed number.
    if !candidates
        .iter()
        .any(|candidate| mac.clone().verify_slice(candidate).is_ok())
    {
        return Err(Rejected::Mismatch);
    }
    if (now - signed_at).abs() > TOLERANCE {
        return Err(Rejected::Stale);
    }
    Ok(())
}

/// Lowercase or uppercase hex to bytes; `None` for anything else.
fn from_hex(text: &str) -> Option<Vec<u8>> {
    if text.is_empty() || !text.len().is_multiple_of(2) {
        return None;
    }
    text.as_bytes()
        .chunks(2)
        .map(|pair| {
            let high = char::from(pair[0]).to_digit(16)?;
            let low = char::from(pair[1]).to_digit(16)?;
            u8::try_from(high * 16 + low).ok()
        })
        .collect()
}

/// The `h1` Paddle would send for `body` signed at `ts`: for tests of the code that
/// receives webhooks.
#[cfg(any(test, feature = "testing"))]
pub fn sign(secret: &str, ts: i64, body: &[u8]) -> String {
    use std::fmt::Write;

    let Ok(mut mac) = <Hmac<Sha256> as KeyInit>::new_from_slice(secret.as_bytes()) else {
        return String::new();
    };
    mac.update(ts.to_string().as_bytes());
    mac.update(b":");
    mac.update(body);
    mac.finalize()
        .into_bytes()
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

#[cfg(test)]
mod tests;
