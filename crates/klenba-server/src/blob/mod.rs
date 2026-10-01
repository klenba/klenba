//! Chunk bytes: the names and the store trait from [`klenba_rules::blob`], and the stores
//! this server keeps them in, on local disk or in an S3-compatible bucket.

use std::io;

use klenba_core::{ChunkId, NamespaceId};

pub use klenba_rules::blob::{BlobName, BlobStore, StoredBlob};

pub mod disk;
pub mod s3;

#[cfg(test)]
pub(crate) mod conformance;

pub use disk::DiskBlobStore;
pub use s3::S3BlobStore;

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
