//! Chunk bytes, behind a trait so they can live on local disk or in a bucket.
//!
//! Every write goes under a name no other write uses: the chunk ID plus a random suffix.
//! So a blob store needs no lock: which chunks exist, and under which names, is the
//! database's business, and bytes nobody recorded are simply leftovers to sweep.

use std::future::Future;
use std::io;

use klenba_core::{ChunkId, NamespaceId};

pub mod disk;
pub mod s3;

#[cfg(test)]
pub(crate) mod conformance;

pub use disk::DiskBlobStore;
pub use s3::S3BlobStore;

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
    /// A name for a new write: 16 random hex digits.
    pub fn random() -> BlobName {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).expect("operating system random number generator failed");
        BlobName::Suffix(bytes.iter().map(|b| format!("{b:02x}")).collect())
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
        bytes: Vec<u8>,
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

/// The store the settings chose.
#[derive(Clone)]
pub enum Blobs {
    Disk(DiskBlobStore),
    S3(S3BlobStore),
}

impl Blobs {
    /// The store `chunk_store` names; `chunks_dir` is the data directory's, for disk.
    pub fn open(
        chunk_store: &crate::config::ChunkStore,
        chunks_dir: &std::path::Path,
    ) -> io::Result<Blobs> {
        Ok(match chunk_store {
            crate::config::ChunkStore::Disk => Blobs::Disk(DiskBlobStore::new(chunks_dir)),
            crate::config::ChunkStore::S3(settings) => Blobs::S3(S3BlobStore::new(settings)?),
        })
    }
}

impl BlobStore for Blobs {
    async fn put(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
        bytes: Vec<u8>,
    ) -> io::Result<BlobName> {
        match self {
            Blobs::Disk(s) => s.put(namespace, id, bytes).await,
            Blobs::S3(s) => s.put(namespace, id, bytes).await,
        }
    }

    async fn get(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
        name: &BlobName,
    ) -> io::Result<Option<Vec<u8>>> {
        match self {
            Blobs::Disk(s) => s.get(namespace, id, name).await,
            Blobs::S3(s) => s.get(namespace, id, name).await,
        }
    }

    async fn delete(&self, namespace: NamespaceId, id: ChunkId, name: &BlobName) -> io::Result<()> {
        match self {
            Blobs::Disk(s) => s.delete(namespace, id, name).await,
            Blobs::S3(s) => s.delete(namespace, id, name).await,
        }
    }

    async fn list(&self, namespace: NamespaceId) -> io::Result<Vec<StoredBlob>> {
        match self {
            Blobs::Disk(s) => s.list(namespace).await,
            Blobs::S3(s) => s.list(namespace).await,
        }
    }

    async fn remove_interrupted(&self, before: i64) -> io::Result<usize> {
        match self {
            Blobs::Disk(s) => s.remove_interrupted(before).await,
            Blobs::S3(s) => s.remove_interrupted(before).await,
        }
    }
}
