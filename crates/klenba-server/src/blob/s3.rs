//! Chunks in an S3-compatible bucket (Cloudflare R2, Amazon S3, MinIO):
//! `chunks/<namespace>/<chunk id>.<suffix>`. A PUT is atomic, so an object is either
//! whole or absent; every write has its own name, so nothing is ever renamed or copied.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use klenba_core::{ChunkId, NamespaceId};
use rusty_s3::actions::ListObjectsV2;
use rusty_s3::{Bucket, Credentials, S3Action, UrlStyle};

use super::{BlobName, BlobStore, StoredBlob};
use crate::config::S3Settings;
use klenba_rules::blob::{bucket_key, bucket_prefix, parse_bucket_key};

/// Where backups of the database live, beside the chunks.
const BACKUPS: &str = "backups/";
/// How long a signed request stays valid: it is sent at once.
const SIGNED_FOR: Duration = Duration::from_secs(15 * 60);
/// How often a request that failed for a passing reason is tried again.
const RETRIES: u32 = 3;

#[derive(Clone)]
pub struct S3BlobStore {
    inner: Arc<Inner>,
}

struct Inner {
    bucket: Bucket,
    credentials: Credentials,
    http: reqwest::Client,
}

fn failed(what: &str, e: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("the bucket {what} failed: {e}"))
}

/// An error with its causes: the HTTP client's own message ("builder error", "error
/// sending request") rarely says why.
fn with_causes(e: &(dyn std::error::Error + 'static)) -> String {
    let mut text = e.to_string();
    let mut source = e.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

impl S3BlobStore {
    pub fn new(settings: &S3Settings) -> io::Result<S3BlobStore> {
        let bucket = Bucket::new(
            settings.endpoint.clone(),
            UrlStyle::Path,
            settings.bucket.clone(),
            settings.region.clone(),
        )
        .map_err(|e| failed("setup", e))?;
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(|e| failed("setup", with_causes(&e)))?;
        Ok(S3BlobStore {
            inner: Arc::new(Inner {
                bucket,
                credentials: Credentials::new(
                    settings.access_key_id.clone(),
                    settings.secret_access_key.clone(),
                ),
                http,
            }),
        })
    }

    /// Stores `bytes` under the name given, replacing an object there: `move-chunks` uses
    /// the same name each run, so running it again leaves no extra copies.
    pub async fn put_as(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
        name: &BlobName,
        bytes: Bytes,
    ) -> io::Result<()> {
        self.put_key(&Self::key(namespace, id, name), bytes).await
    }

    /// An object's size, if it is there.
    pub async fn size_of(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
        name: &BlobName,
    ) -> io::Result<Option<u64>> {
        let key = Self::key(namespace, id, name);
        let url = || {
            self.inner
                .bucket
                .head_object(Some(&self.inner.credentials), &key)
                .sign(SIGNED_FOR)
        };
        let response = self.send("check", || self.inner.http.head(url())).await?;
        match response.status().as_u16() {
            404 => Ok(None),
            s if (200..300).contains(&s) => Ok(response
                .headers()
                .get(reqwest::header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()?.parse().ok())),
            _ => Err(unexpected("check", response).await),
        }
    }

    fn key(namespace: NamespaceId, id: ChunkId, name: &BlobName) -> String {
        bucket_key(namespace, id, name)
    }

    /// Sends a request, trying again after connection errors, 5xx and 429, with backoff.
    async fn send(
        &self,
        what: &str,
        request: impl Fn() -> reqwest::RequestBuilder,
    ) -> io::Result<reqwest::Response> {
        let mut wait = Duration::from_millis(200);
        for attempt in 0..=RETRIES {
            let passing = match request().send().await {
                Ok(response) => {
                    let status = response.status();
                    if !(status.is_server_error() || status.as_u16() == 429) {
                        return Ok(response);
                    }
                    let body = response.text().await.unwrap_or_default();
                    format!("{status}: {}", body.trim())
                }
                // Without the URL: a presigned one carries its signature.
                Err(e) => with_causes(&e.without_url()),
            };
            if attempt == RETRIES {
                return Err(failed(what, passing));
            }
            tokio::time::sleep(wait).await;
            wait *= 2;
        }
        unreachable!("the last attempt returns")
    }
}

/// An object found by listing.
struct Listed {
    key: String,
    last_modified: String,
    size: u64,
}

impl S3BlobStore {
    /// Stores `bytes` under `key`, replacing an object there.
    async fn put_key(&self, key: &str, bytes: Bytes) -> io::Result<()> {
        let url = || {
            self.inner
                .bucket
                .put_object(Some(&self.inner.credentials), key)
                .sign(SIGNED_FOR)
        };
        let response = self
            .send("upload", || self.inner.http.put(url()).body(bytes.clone()))
            .await?;
        if !response.status().is_success() {
            return Err(unexpected("upload", response).await);
        }
        Ok(())
    }

    /// The object under `key`, or none when there is none.
    async fn get_key(&self, key: &str) -> io::Result<Option<Vec<u8>>> {
        let url = || {
            self.inner
                .bucket
                .get_object(Some(&self.inner.credentials), key)
                .sign(SIGNED_FOR)
        };
        let response = self.send("download", || self.inner.http.get(url())).await?;
        match response.status().as_u16() {
            404 => Ok(None),
            s if (200..300).contains(&s) => {
                let bytes = response
                    .bytes()
                    .await
                    .map_err(|e| failed("download", e.without_url()))?;
                Ok(Some(bytes.to_vec()))
            }
            _ => Err(unexpected("download", response).await),
        }
    }

    /// Removes the object under `key`. One that is not there is not an error.
    async fn delete_key(&self, key: &str) -> io::Result<()> {
        let url = || {
            self.inner
                .bucket
                .delete_object(Some(&self.inner.credentials), key)
                .sign(SIGNED_FOR)
        };
        let response = self
            .send("removal", || self.inner.http.delete(url()))
            .await?;
        match response.status().as_u16() {
            404 => Ok(()),
            s if (200..300).contains(&s) => Ok(()),
            _ => Err(unexpected("removal", response).await),
        }
    }

    /// Every object whose key starts with `prefix`, page after page.
    async fn list_keys(&self, prefix: &str) -> io::Result<Vec<Listed>> {
        let mut found = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let url = || {
                let mut action = self
                    .inner
                    .bucket
                    .list_objects_v2(Some(&self.inner.credentials));
                action.with_prefix(prefix);
                if let Some(token) = &token {
                    action.with_continuation_token(token.clone());
                }
                action.sign(SIGNED_FOR)
            };
            let response = self.send("listing", || self.inner.http.get(url())).await?;
            if !response.status().is_success() {
                return Err(unexpected("listing", response).await);
            }
            let text = response
                .text()
                .await
                .map_err(|e| failed("listing", e.without_url()))?;
            let page = ListObjectsV2::parse_response(&text).map_err(|e| failed("listing", e))?;
            found.extend(page.contents.into_iter().map(|o| Listed {
                key: o.key,
                last_modified: o.last_modified,
                size: o.size,
            }));
            match page.next_continuation_token {
                Some(next) => token = Some(next),
                None => return Ok(found),
            }
        }
    }

    // Backups: objects under `backups/`, beside the chunks.

    /// Stores `bytes` as the backup file `file`, replacing one there.
    pub async fn put_backup(&self, file: &str, bytes: Vec<u8>) -> io::Result<()> {
        self.put_key(&format!("{BACKUPS}{file}"), bytes.into())
            .await
    }

    /// The backup file `file`, or none when there is none.
    pub async fn get_backup(&self, file: &str) -> io::Result<Option<Vec<u8>>> {
        self.get_key(&format!("{BACKUPS}{file}")).await
    }

    /// Removes the backup file `file`. One that is not there is not an error.
    pub async fn delete_backup(&self, file: &str) -> io::Result<()> {
        self.delete_key(&format!("{BACKUPS}{file}")).await
    }

    /// Every file under `backups/`, with its size in bytes.
    pub async fn list_backups(&self) -> io::Result<Vec<(String, u64)>> {
        Ok(self
            .list_keys(BACKUPS)
            .await?
            .into_iter()
            .filter_map(|o| Some((o.key.strip_prefix(BACKUPS)?.to_owned(), o.size)))
            .collect())
    }
}

/// An error for a response that is neither success nor an expected status.
async fn unexpected(what: &str, response: reqwest::Response) -> io::Error {
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    failed(what, format!("{status}: {}", body.trim()))
}

impl BlobStore for S3BlobStore {
    async fn put(&self, namespace: NamespaceId, id: ChunkId, bytes: Bytes) -> io::Result<BlobName> {
        let name = BlobName::random()?;
        self.put_as(namespace, id, &name, bytes).await?;
        Ok(name)
    }

    async fn get(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
        name: &BlobName,
    ) -> io::Result<Option<Vec<u8>>> {
        self.get_key(&Self::key(namespace, id, name)).await
    }

    async fn delete(&self, namespace: NamespaceId, id: ChunkId, name: &BlobName) -> io::Result<()> {
        self.delete_key(&Self::key(namespace, id, name)).await
    }

    async fn list(&self, namespace: NamespaceId) -> io::Result<Vec<StoredBlob>> {
        let prefix = bucket_prefix(namespace);
        Ok(self
            .list_keys(&prefix)
            .await?
            .iter()
            .filter_map(|o| parse_key(&o.key, &o.last_modified))
            .collect())
    }

    async fn remove_interrupted(&self, _before: i64) -> io::Result<usize> {
        Ok(0) // A PUT is whole or absent: nothing is left half-written.
    }
}

/// A listed key back into a blob, if it is a chunk's.
fn parse_key(key: &str, last_modified: &str) -> Option<StoredBlob> {
    let (namespace, id, name) = parse_bucket_key(key)?;
    Some(StoredBlob {
        namespace,
        id,
        name,
        stored_at: unix_seconds(last_modified)?,
    })
}

/// `2026-09-30T06:18:01.000Z` as Unix seconds.
fn unix_seconds(text: &str) -> Option<i64> {
    let number = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    // Days from the civil calendar, after Howard Hinnant's algorithm.
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blob::conformance;
    use crate::testing::TestBucket;

    #[test]
    fn times_and_keys() {
        assert_eq!(unix_seconds("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(
            unix_seconds("2026-09-30T06:18:01.000Z"),
            Some(1_790_749_081)
        );
        assert_eq!(unix_seconds("2024-02-29T12:00:00Z"), Some(1_709_208_000));
        assert_eq!(unix_seconds("nonsense"), None);
        let (ns, id) = (
            NamespaceId::from_bytes([1; 16]),
            ChunkId::from_bytes([2; 32]),
        );
        let key = S3BlobStore::key(ns, id, &BlobName::Suffix("ab12".into()));
        assert_eq!(key, format!("chunks/{}/{}.ab12", ns.to_hex(), id.to_hex()));
        let blob = parse_key(&key, "1970-01-01T00:01:00.000Z").unwrap();
        assert_eq!((blob.namespace, blob.id, blob.stored_at), (ns, id, 60));
        assert!(parse_key("backups/db.sqlite", "1970-01-01T00:00:00Z").is_none());
        assert!(parse_key("chunks/not-hex/x", "1970-01-01T00:00:00Z").is_none());
    }

    #[tokio::test]
    async fn backups_beside_the_chunks() {
        let bucket = TestBucket::start().await;
        let store = S3BlobStore::new(&bucket.settings()).unwrap();
        let ns = NamespaceId::from_bytes([3; 16]);
        let chunk = store
            .put(ns, ChunkId::from_bytes([3; 32]), vec![3].into())
            .await
            .unwrap();
        assert!(store.list_backups().await.unwrap().is_empty());
        assert_eq!(store.get_backup("a.klenba-backup").await.unwrap(), None);

        store
            .put_backup("a.klenba-backup", vec![1; 10])
            .await
            .unwrap();
        store
            .put_backup("b.klenba-backup", vec![2; 20])
            .await
            .unwrap();
        assert_eq!(
            store.get_backup("a.klenba-backup").await.unwrap(),
            Some(vec![1; 10])
        );
        let mut listed = store.list_backups().await.unwrap();
        listed.sort();
        assert_eq!(
            listed,
            vec![
                ("a.klenba-backup".to_owned(), 10),
                ("b.klenba-backup".to_owned(), 20)
            ]
        );
        // Each listing sees only its own.
        let chunks = store.list(ns).await.unwrap();
        assert_eq!((chunks.len(), &chunks[0].name), (1, &chunk));
        assert!(bucket.keys().iter().any(|k| k == "backups/a.klenba-backup"));

        store.delete_backup("a.klenba-backup").await.unwrap();
        store.delete_backup("a.klenba-backup").await.unwrap();
        assert_eq!(store.list_backups().await.unwrap().len(), 1);
        assert_eq!(store.get_backup("a.klenba-backup").await.unwrap(), None);
    }

    #[tokio::test]
    async fn conforms() {
        let bucket = TestBucket::start().await;
        conformance::run(S3BlobStore::new(&bucket.settings()).unwrap()).await;
    }

    #[tokio::test]
    async fn listing_goes_past_one_page() {
        let bucket = TestBucket::start().await;
        let store = S3BlobStore::new(&bucket.settings()).unwrap();
        let ns = NamespaceId::from_bytes([7; 16]);
        for n in 0..1005u16 {
            let mut id = [0u8; 32];
            id[..2].copy_from_slice(&n.to_be_bytes());
            store
                .put(ns, ChunkId::from_bytes(id), vec![1].into())
                .await
                .unwrap();
        }
        assert_eq!(store.list(ns).await.unwrap().len(), 1005);
    }

    #[tokio::test]
    async fn an_unreachable_bucket_is_an_error() {
        let mut bucket = TestBucket::start().await;
        let store = S3BlobStore::new(&bucket.settings()).unwrap();
        bucket.stop();
        let (ns, id) = (
            NamespaceId::from_bytes([8; 16]),
            ChunkId::from_bytes([8; 32]),
        );
        let err = store.put(ns, id, vec![1].into()).await.unwrap_err();
        assert!(
            err.to_string().contains("the bucket upload failed"),
            "{err}"
        );
        let text = err.to_string();
        assert!(
            text.contains("tcp connect error"),
            "says why, not just that it failed: {text}"
        );
        // A presigned URL carries its signature, which must not reach a log.
        for secret in ["X-Amz-Signature", "X-Amz-Credential", "http://"] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
    }

    /// Against a real bucket, when one is named: `KLENBA_TEST_S3_ENDPOINT`, `_BUCKET`,
    /// `_ACCESS_KEY_ID` and `_SECRET_ACCESS_KEY` (and optionally `_REGION`). The bucket
    /// must hold no chunks.
    #[tokio::test]
    async fn conforms_with_a_real_bucket() {
        let var = |name: &str| std::env::var(format!("KLENBA_TEST_S3_{name}")).ok();
        let (Some(endpoint), Some(bucket), Some(key), Some(secret)) = (
            var("ENDPOINT"),
            var("BUCKET"),
            var("ACCESS_KEY_ID"),
            var("SECRET_ACCESS_KEY"),
        ) else {
            return;
        };
        let settings = S3Settings {
            endpoint: endpoint.parse().unwrap(),
            bucket,
            region: var("REGION").unwrap_or_else(|| "auto".into()),
            access_key_id: key,
            secret_access_key: secret,
        };
        conformance::run(S3BlobStore::new(&settings).unwrap()).await;
    }
}
