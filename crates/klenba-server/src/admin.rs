//! What the `klenba-server admin` commands do, on the same store the server uses.
//! Safe to run while the server is serving: changes apply from its next request.

use crate::accounts;
use crate::error::ApiError;
use crate::store::{AccountStore, AccountTx, NamespaceStore, NamespaceTx};

/// What `admin users` shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserSummary {
    pub username: String,
    pub disabled: bool,
    pub usage_bytes: u64,
    pub quota_bytes: Option<u64>,
    pub devices: u64,
}

pub async fn invite<S: AccountStore>(
    store: &S,
    username: &str,
    now: i64,
) -> Result<(String, i64), String> {
    accounts::create_invite(store, username, now)
        .await
        .map_err(|e: ApiError| e.message)
}

/// Every user with their usage: the total of the namespaces they own.
pub async fn users<S: AccountStore + NamespaceStore>(
    store: &S,
) -> Result<Vec<UserSummary>, String> {
    let text = |e: crate::store::StoreError| e.to_string();
    let mut accounts = store.read_accounts().await.map_err(text)?;
    let mut summaries = Vec::new();
    for user in accounts.user_listings().await.map_err(text)? {
        let mut usage_bytes = 0;
        for ns in accounts.owned_namespaces(user.id).await.map_err(text)? {
            let mut tx = store.read_namespace(ns).await.map_err(text)?;
            usage_bytes += tx.usage().await.map_err(text)?;
        }
        summaries.push(UserSummary {
            username: user.username,
            disabled: user.disabled,
            usage_bytes,
            quota_bytes: user.quota_bytes,
            devices: user.devices,
        });
    }
    Ok(summaries)
}

pub async fn set_disabled<S: AccountStore>(
    store: &S,
    username: &str,
    disabled: bool,
) -> Result<(), String> {
    let mut tx = store.write_accounts().await.map_err(|e| e.to_string())?;
    if !tx
        .set_disabled(username, disabled)
        .await
        .map_err(|e| e.to_string())?
    {
        return Err(format!("no user named `{username}`"));
    }
    tx.commit().await.map_err(|e| e.to_string())
}

pub async fn set_quota<S: AccountStore>(
    store: &S,
    username: &str,
    quota: Option<u64>,
) -> Result<(), String> {
    let mut tx = store.write_accounts().await.map_err(|e| e.to_string())?;
    if !tx
        .set_quota(username, quota)
        .await
        .map_err(|e| e.to_string())?
    {
        return Err(format!("no user named `{username}`"));
    }
    tx.commit().await.map_err(|e| e.to_string())
}

/// `unlimited`, a byte count, or a number with a unit: `KB`/`MB`/`GB`/`TB` (powers of
/// 1000) or `KiB`/`MiB`/`GiB`/`TiB` (powers of 1024). Units are case-insensitive.
pub fn parse_size(text: &str) -> Result<Option<u64>, String> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("unlimited") {
        return Ok(None);
    }
    let split = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: u64 = number
        .parse()
        .map_err(|_| format!("`{text}` is not a size like 10GiB, 500MB or unlimited"))?;
    let multiplier: u64 = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "kb" => 1000,
        "mb" => 1000u64.pow(2),
        "gb" => 1000u64.pow(3),
        "tb" => 1000u64.pow(4),
        "kib" => 1 << 10,
        "mib" => 1 << 20,
        "gib" => 1 << 30,
        "tib" => 1 << 40,
        other => return Err(format!("unknown size unit `{other}`")),
    };
    number
        .checked_mul(multiplier)
        .map(Some)
        .ok_or_else(|| format!("`{text}` is too large"))
}

/// Bytes in binary units, e.g. `1.5 GiB`.
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Unix seconds as `YYYY-MM-DD HH:MM UTC`.
pub fn format_time(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    let secs = unix.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        secs / 3600,
        secs % 3600 / 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(parse_size("unlimited"), Ok(None));
        assert_eq!(parse_size("1024"), Ok(Some(1024)));
        assert_eq!(parse_size("10GiB"), Ok(Some(10 << 30)));
        assert_eq!(parse_size("500 MB"), Ok(Some(500_000_000)));
        assert_eq!(parse_size("2tib"), Ok(Some(2 << 40)));
        assert!(parse_size("ten").is_err());
        assert!(parse_size("5 parsecs").is_err());
        assert!(parse_size("99999999999999TiB").is_err());
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536 << 20), "1.5 GiB");
    }

    #[test]
    fn times() {
        assert_eq!(format_time(0), "1970-01-01 00:00 UTC");
        assert_eq!(format_time(1_800_000_000), "2027-01-15 08:00 UTC");
        assert_eq!(format_time(951_782_400), "2000-02-29 00:00 UTC");
    }
}
