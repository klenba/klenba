//! Backups of a server's data to its chunk bucket, encrypted with a key the owner keeps
//! apart from both: the key, the names, the sealed format, and when one is due. Shared
//! by the home server, which backs up its database, and the Worker, which backs up an
//! export of its objects.

pub mod format;
pub mod name;

use std::fmt;

use zeroize::Zeroizing;

/// How many backups are kept: the newest.
pub const KEPT: usize = 7;

/// A backup is due when the newest is more than this old.
pub const DUE_AFTER_SECS: i64 = 24 * 60 * 60;

/// Whether a backup is due at `now`, given when the newest was taken: there is none, or
/// it is more than a day old.
pub fn due(now: i64, newest: Option<i64>) -> bool {
    match newest {
        None => true,
        Some(taken_at) => now - taken_at > DUE_AFTER_SECS,
    }
}

/// The backup names to remove so that only the newest [`KEPT`] remain. Names sort by
/// time, so this takes any order.
pub fn to_remove(names: &[String]) -> Vec<String> {
    let mut sorted = names.to_vec();
    sorted.sort_by(|a, b| b.cmp(a));
    sorted.into_iter().skip(KEPT).collect()
}

/// The key backups are encrypted with: 256 random bits, written as 64 hex digits.
#[derive(Clone)]
pub struct BackupKey(Zeroizing<[u8; 32]>);

/// Compared in constant time: every byte is looked at, whatever the first difference.
impl PartialEq for BackupKey {
    fn eq(&self, other: &BackupKey) -> bool {
        let differ = self
            .0
            .iter()
            .zip(other.0.iter())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b));
        differ == 0
    }
}

impl Eq for BackupKey {}

impl BackupKey {
    /// A new key from the operating system's random generator.
    pub fn random() -> BackupKey {
        let mut key = Zeroizing::new([0u8; 32]);
        crate::random::fill(&mut *key);
        BackupKey(key)
    }

    /// A key from its 64 hex digits, surrounding whitespace ignored.
    pub fn parse(text: &str) -> Option<BackupKey> {
        let text = text.trim().as_bytes();
        if text.len() != 64 {
            return None;
        }
        let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
        let mut key = Zeroizing::new([0u8; 32]);
        for (byte, pair) in key.iter_mut().zip(text.chunks(2)) {
            *byte = digit(pair[0])? << 4 | digit(pair[1])?;
        }
        Some(BackupKey(key))
    }

    /// The 64 hex digits, as `klenba-server admin backup-key` prints them.
    pub fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub(crate) fn bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for BackupKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BackupKey(hidden)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 24 * 60 * 60;

    #[test]
    fn a_backup_a_day() {
        assert!(due(DAY, None), "none yet");
        assert!(!due(DAY + 23 * 3600, Some(DAY)), "23 hours old");
        assert!(!due(2 * DAY, Some(DAY)), "exactly a day old");
        assert!(due(2 * DAY + 1, Some(DAY)), "more than a day old");
    }

    #[test]
    fn the_seven_newest_are_kept() {
        let names: Vec<String> = (1..=9).map(|d| format!("202610{d:02}T030000Z")).collect();
        let mut shuffled = names.clone();
        shuffled.reverse();
        shuffled.swap(0, 4);
        assert_eq!(
            to_remove(&shuffled),
            vec!["20261002T030000Z".to_owned(), "20261001T030000Z".to_owned()]
        );
        assert!(to_remove(&names[..7]).is_empty());
    }

    #[test]
    fn keys_as_hex() {
        let key = BackupKey::random();
        assert_eq!(BackupKey::parse(&format!(" {}\n", key.to_hex())), Some(key));
        assert_eq!(BackupKey::parse("00"), None);
        assert_eq!(BackupKey::parse(&"g".repeat(64)), None);
        assert_eq!(format!("{:?}", BackupKey::random()), "BackupKey(hidden)");
    }
}
