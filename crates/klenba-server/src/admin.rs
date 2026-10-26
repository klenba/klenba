//! What the `klenba-server admin` commands do, on the same store the server uses: the
//! shared rules in [`klenba_rules::admin`], with messages for the terminal. Safe to run
//! while the server is serving: changes apply from its next request.

use klenba_protocol::AdminUser;
use klenba_rules::admin;

use crate::error::ApiError;
use crate::store::{AccountStore, NamespaceStore, NamespaceTx};

fn message(e: ApiError) -> String {
    e.message
}

pub async fn invite<S: AccountStore>(
    store: &S,
    username: &str,
    now: i64,
) -> Result<(String, i64), String> {
    admin::invite(store, username, None, now)
        .await
        .map_err(message)
}

/// Every user with their usage: the total of the namespaces they own.
pub async fn users<S: AccountStore + NamespaceStore>(store: &S) -> Result<Vec<AdminUser>, String> {
    let mut users = Vec::new();
    for (user, owned) in admin::users(store).await.map_err(message)? {
        let mut usage_bytes = 0;
        for ns in owned {
            let mut tx = store.read_namespace(ns).await.map_err(|e| e.to_string())?;
            usage_bytes =
                u64::saturating_add(usage_bytes, tx.usage().await.map_err(|e| e.to_string())?);
        }
        users.push(AdminUser {
            username: user.username,
            disabled: user.disabled,
            usage_bytes,
            quota_bytes: user.quota_bytes,
            devices: user.devices,
        });
    }
    Ok(users)
}

pub async fn set_disabled<S: AccountStore>(
    store: &S,
    username: &str,
    disabled: bool,
) -> Result<(), String> {
    admin::set_disabled(store, username, disabled)
        .await
        .map_err(message)
}

pub async fn set_quota<S: AccountStore>(
    store: &S,
    username: &str,
    quota: Option<u64>,
) -> Result<(), String> {
    admin::set_quota(store, username, quota)
        .await
        .map_err(message)
}

/// Deletes a disabled user and the data of the namespaces they own: the chunk bytes, then
/// the records. A user who is not disabled is refused.
pub async fn delete_user<S, B>(store: &S, blobs: &B, username: &str) -> Result<(), String>
where
    S: AccountStore + NamespaceStore + Clone,
    B: klenba_rules::blob::BlobStore,
{
    admin::delete_user(store, store, blobs, username)
        .await
        .map_err(message)
}

pub use klenba_core::size::{format_size, parse_size};

/// Everything the database holds, and the server secret, as the move to Cloudflare
/// carries them: read in one snapshot, so meant for a stopped server.
pub async fn export(
    store: &crate::store::SqliteStore,
    secret: &[u8; 32],
    now: i64,
) -> Result<klenba_protocol::export::Export, String> {
    let (accounts, namespaces) = store.export_rows().await.map_err(|e| e.to_string())?;
    Ok(klenba_protocol::export::Export {
        version: klenba_protocol::export::EXPORT_VERSION,
        exported_at: now,
        secret: *secret,
        accounts,
        namespaces,
    })
}

/// Writes `export` to `path` as JSON, readable and writable only by its owner: it holds
/// the server secret.
pub fn write_export(
    path: &std::path::Path,
    export: &klenba_protocol::export::Export,
) -> Result<(), String> {
    use std::io::Write;
    let json = serde_json::to_vec_pretty(export).map_err(|e| e.to_string())?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let cannot = |e: std::io::Error| format!("cannot write {}: {e}", path.display());
    let mut file = options.open(path).map_err(cannot)?;
    // An existing file keeps its mode through `open`: set it either way.
    #[cfg(unix)]
    file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))
        .map_err(cannot)?;
    file.write_all(&json)
        .and_then(|()| file.sync_all())
        .map_err(cannot)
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
    fn times() {
        assert_eq!(format_time(0), "1970-01-01 00:00 UTC");
        assert_eq!(format_time(1_800_000_000), "2027-01-15 08:00 UTC");
        assert_eq!(format_time(951_782_400), "2000-02-29 00:00 UTC");
    }

    use klenba_core::{ChunkId, NamespaceId, UserId};
    use klenba_rules::blob::BlobStore;
    use klenba_rules::memory::MemoryBlobs;
    use klenba_rules::store::{AccountStore, AccountTx, NamespaceStore, NamespaceTx, UserRow};

    use crate::store::SqliteStore;
    use crate::store::sqlite::tests::temp_store;

    /// A user `userN` with a namespace holding one chunk, in the database and the bucket.
    async fn user_with_a_chunk(store: &SqliteStore, blobs: &MemoryBlobs, n: u8) -> NamespaceId {
        let (id, ns) = (
            UserId::from_bytes([n; 16]),
            NamespaceId::from_bytes([n + 100; 16]),
        );
        let mut tx = store.write_accounts().await.unwrap();
        tx.insert_user(&UserRow {
            id,
            username: format!("user{n}"),
            disabled: false,
            quota_bytes: None,
            created_at: 0,
            password_verifier: [0; 32],
            recovery_verifier: [0; 32],
            bundle: Vec::new(),
            bundle_rev: 1,
        })
        .await
        .unwrap();
        tx.insert_namespace(ns, id).await.unwrap();
        tx.insert_mount(id, ns, "/").await.unwrap();
        tx.commit().await.unwrap();
        let chunk = ChunkId::from_bytes([n; 32]);
        let name = blobs
            .put(ns, chunk, bytes::Bytes::from_static(b"sealed"))
            .await
            .unwrap();
        let mut tx = store.write_namespace(ns).await.unwrap();
        tx.insert_chunk(chunk, 6, 0, &name).await.unwrap();
        tx.add_usage(6).await.unwrap();
        tx.commit().await.unwrap();
        ns
    }

    async fn usage(store: &SqliteStore, ns: NamespaceId) -> u64 {
        store
            .read_namespace(ns)
            .await
            .unwrap()
            .usage()
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_disabled_user_is_deleted_with_their_data_and_nobody_elses() {
        let (store, _dir) = temp_store().await;
        let blobs = MemoryBlobs::default();
        let gone = user_with_a_chunk(&store, &blobs, 1).await;
        let kept = user_with_a_chunk(&store, &blobs, 2).await;
        set_disabled(&store, "user1", true).await.unwrap();

        delete_user(&store, &blobs, "user1").await.unwrap();

        let names: Vec<_> = users(&store)
            .await
            .unwrap()
            .into_iter()
            .map(|u| u.username)
            .collect();
        assert_eq!(names, ["user2"]);
        assert_eq!(usage(&store, gone).await, 0);
        assert!(blobs.list(gone).await.unwrap().is_empty());
        assert_eq!(usage(&store, kept).await, 6);
        assert_eq!(blobs.list(kept).await.unwrap().len(), 1);
        invite(&store, "user1", 10).await.unwrap();
    }

    #[tokio::test]
    async fn a_working_account_is_not_deleted() {
        let (store, _dir) = temp_store().await;
        let blobs = MemoryBlobs::default();
        let ns = user_with_a_chunk(&store, &blobs, 1).await;

        let refused = delete_user(&store, &blobs, "user1").await.unwrap_err();

        assert!(refused.contains("disable"), "{refused}");
        assert_eq!(users(&store).await.unwrap().len(), 1);
        assert_eq!(usage(&store, ns).await, 6);
        assert_eq!(blobs.list(ns).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_unknown_user_is_an_error() {
        let (store, _dir) = temp_store().await;
        let refused = delete_user(&store, &MemoryBlobs::default(), "nobody")
            .await
            .unwrap_err();
        assert!(refused.contains("no user named"), "{refused}");
    }
}
