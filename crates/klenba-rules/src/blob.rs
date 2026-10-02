//! Chunk bytes, behind a trait so they can live on local disk or in a bucket.
//!
//! Every write goes under a name no other write uses: the chunk ID plus a random suffix.
//! So a blob store needs no lock: which chunks exist, and under which names, is the
//! database's business, and bytes nobody recorded are simply leftovers to sweep.

use std::future::Future;
use std::io;

use bytes::Bytes;
use klenba_core::{ChunkId, NamespaceId};

/// The part of a chunk's stored name after its ID. Chunks stored on disk before names
/// existed have none.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum BlobName {
    /// `<chunk id>`, on disk only.
    Old,
    /// `<chunk id>.<suffix>`: lowercase letters and digits.
    Suffix(String),
}

impl BlobName {
    /// A name for a new write: 16 random hex digits. Fails only if the operating system's
    /// random generator does, which fails the write rather than the process.
    pub fn random() -> io::Result<BlobName> {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).map_err(io::Error::other)?;
        Ok(BlobName::Suffix(
            bytes.iter().map(|b| format!("{b:02x}")).collect(),
        ))
    }

    /// As the database records it: the suffix, or none for an old name.
    pub fn as_db(&self) -> Option<&str> {
        match self {
            BlobName::Old => None,
            BlobName::Suffix(s) => Some(s),
        }
    }

    pub fn from_db(value: Option<String>) -> BlobName {
        value.map_or(BlobName::Old, BlobName::Suffix)
    }

    /// A chunk's file or object name: `<chunk id>` or `<chunk id>.<suffix>`.
    pub fn file_name(&self, id: ChunkId) -> String {
        match self {
            BlobName::Old => id.to_hex(),
            BlobName::Suffix(s) => format!("{}.{s}", id.to_hex()),
        }
    }

    /// Reads a file or object name back into a chunk ID and name, if it is one.
    pub fn parse(file_name: &str) -> Option<(ChunkId, BlobName)> {
        let (id, name) = match file_name.split_once('.') {
            None => (file_name, BlobName::Old),
            Some((id, suffix))
                if !suffix.is_empty()
                    && suffix
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()) =>
            {
                (id, BlobName::Suffix(suffix.to_owned()))
            }
            Some(_) => return None,
        };
        Some((ChunkId::from_hex(id)?, name))
    }
}

/// Where chunks live in a bucket, so the bucket can hold other things too.
pub const BUCKET_PREFIX: &str = "chunks/";

/// A chunk's key in a bucket: `chunks/<namespace>/<file name>`. The home server's S3
/// store and the Worker's R2 use the same keys, so either reads what the other wrote.
pub fn bucket_key(namespace: NamespaceId, id: ChunkId, name: &BlobName) -> String {
    format!("{}{}", bucket_prefix(namespace), name.file_name(id))
}

/// What every key of `namespace`'s chunks starts with.
pub fn bucket_prefix(namespace: NamespaceId) -> String {
    format!("{BUCKET_PREFIX}{}/", namespace.to_hex())
}

/// A listed key back into its namespace, chunk and name, if it is a chunk's.
pub fn parse_bucket_key(key: &str) -> Option<(NamespaceId, ChunkId, BlobName)> {
    let (namespace, file) = key.strip_prefix(BUCKET_PREFIX)?.split_once('/')?;
    let (id, name) = BlobName::parse(file)?;
    Some((NamespaceId::from_hex(namespace)?, id, name))
}

/// A blob found by [`BlobStore::list`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBlob {
    pub namespace: NamespaceId,
    pub id: ChunkId,
    pub name: BlobName,
    /// When it was stored, in Unix seconds.
    pub stored_at: i64,
}

/// Stores chunk envelopes, each under a name no other write uses.
pub trait BlobStore: Clone + Send + Sync + 'static {
    /// Stores `bytes` durably under a new name for the chunk, and returns the name. No
    /// other write uses that name, so this needs no lock.
    fn put(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
        bytes: Bytes,
    ) -> impl Future<Output = io::Result<BlobName>> + Send;
    fn get(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
        name: &BlobName,
    ) -> impl Future<Output = io::Result<Option<Vec<u8>>>> + Send;
    /// Removes a blob. A blob that is not there is not an error.
    fn delete(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
        name: &BlobName,
    ) -> impl Future<Output = io::Result<()>> + Send;
    /// Every chunk blob stored for `namespace`, with when, for sweeping leftovers.
    fn list(
        &self,
        namespace: NamespaceId,
    ) -> impl Future<Output = io::Result<Vec<StoredBlob>>> + Send;
    /// Removes the remains of writes a crash interrupted, from before `before` (Unix
    /// seconds). Returns how many.
    fn remove_interrupted(&self, before: i64) -> impl Future<Output = io::Result<usize>> + Send;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucket_keys_read_back() {
        let (ns, id) = (NamespaceId::random(), ChunkId::from_bytes([7; 32]));
        let name = BlobName::Suffix("0123456789abcdef".into());
        let key = bucket_key(ns, id, &name);
        assert_eq!(
            key,
            format!("chunks/{}/{}.0123456789abcdef", ns.to_hex(), id.to_hex())
        );
        assert!(key.starts_with(&bucket_prefix(ns)));
        assert_eq!(parse_bucket_key(&key), Some((ns, id, name)));
        for other in [
            "backups/20261001T075724Z.klenba-backup",
            "chunks/x/y",
            "chunks/",
        ] {
            assert_eq!(parse_bucket_key(other), None, "{other}");
        }
    }
}
