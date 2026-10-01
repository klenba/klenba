//! Chunk bytes in R2, under the home server's keys (`klenba_rules::blob::bucket_key`),
//! so each reads what the other wrote. Used by the front door and by a namespace
//! object's cleanup, never inside a call: a call may not wait, and R2 does.
//!
//! Not a `BlobStore`: R2's types are not `Send`, which the trait's futures must be.

use std::io;

use klenba_core::{ChunkId, NamespaceId};
use klenba_rules::blob::{BlobName, StoredBlob, bucket_key, bucket_prefix, parse_bucket_key};
use worker::{Bucket, ByteStream, Env, Result};

/// The binding `wrangler.toml` gives the bucket.
pub const BINDING: &str = "CHUNKS";

/// The chunk bucket.
pub struct Chunks(Bucket);

impl Chunks {
    pub fn new(env: &Env) -> Result<Chunks> {
        env.bucket(BINDING).map(Chunks)
    }

    /// Stores `bytes` under a new name for the chunk, and returns the name.
    pub async fn put(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
        bytes: Vec<u8>,
    ) -> Result<BlobName> {
        let name = BlobName::random();
        self.0
            .put(bucket_key(namespace, id, &name), bytes)
            .execute()
            .await?;
        Ok(name)
    }

    /// The bytes stored under `name`, to stream, or none if there are none.
    pub async fn get(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
        name: &BlobName,
    ) -> Result<Option<ByteStream>> {
        let Some(object) = self
            .0
            .get(bucket_key(namespace, id, name))
            .execute()
            .await?
        else {
            return Ok(None);
        };
        object.body().map(|body| body.stream()).transpose()
    }

    /// Deletes the bytes stored under `name`. Deleting what is not there succeeds.
    pub async fn delete(&self, namespace: NamespaceId, id: ChunkId, name: &BlobName) -> Result<()> {
        self.0.delete(bucket_key(namespace, id, name)).await
    }

    /// Every chunk's bytes stored for `namespace`, with when each was stored, page by page.
    pub async fn list(&self, namespace: NamespaceId) -> Result<Vec<StoredBlob>> {
        let prefix = bucket_prefix(namespace);
        let mut blobs = Vec::new();
        let mut cursor = None;
        loop {
            let mut listing = self.0.list().prefix(prefix.clone());
            if let Some(cursor) = cursor.take() {
                listing = listing.cursor(cursor);
            }
            let page = listing.execute().await?;
            for object in page.objects() {
                if let Some((namespace, id, name)) = parse_bucket_key(&object.key()) {
                    blobs.push(StoredBlob {
                        namespace,
                        id,
                        name,
                        stored_at: (object.uploaded().as_millis() / 1000) as i64,
                    });
                }
            }
            match page.cursor() {
                Some(next) if page.truncated() => cursor = Some(next),
                _ => return Ok(blobs),
            }
        }
    }
}

/// The blob store a namespace object's rules get: it keeps no bytes, and refuses every
/// use, so a rule that reached for bytes inside a call would fail loudly. Bytes go
/// through [`Chunks`], outside calls.
#[derive(Clone, Default)]
pub struct NoBytes;

fn refused<T>() -> io::Result<T> {
    Err(io::Error::other(
        "a namespace object keeps no chunk bytes: they are in R2",
    ))
}

impl klenba_rules::blob::BlobStore for NoBytes {
    async fn put(&self, _: NamespaceId, _: ChunkId, _: Vec<u8>) -> io::Result<BlobName> {
        refused()
    }

    async fn get(&self, _: NamespaceId, _: ChunkId, _: &BlobName) -> io::Result<Option<Vec<u8>>> {
        refused()
    }

    async fn delete(&self, _: NamespaceId, _: ChunkId, _: &BlobName) -> io::Result<()> {
        refused()
    }

    async fn list(&self, _: NamespaceId) -> io::Result<Vec<StoredBlob>> {
        refused()
    }

    async fn remove_interrupted(&self, _: i64) -> io::Result<usize> {
        refused()
    }
}
