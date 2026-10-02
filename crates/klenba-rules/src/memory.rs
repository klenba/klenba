//! What lives in memory only: chunk bytes kept in a map, and the host's clock. For tests,
//! and for a Worker until its chunk bytes live in R2.

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex};
#[cfg(not(target_arch = "wasm32"))]
use std::time::{SystemTime, UNIX_EPOCH};

use klenba_core::{ChunkId, NamespaceId};

use crate::blob::{BlobName, BlobStore, StoredBlob};

/// Chunk bytes in memory: the blob store contract with neither a disk nor a bucket.
#[derive(Clone, Default)]
pub struct MemoryBlobs {
    stored: Arc<Mutex<Blobs>>,
}

/// Each blob, by its namespace, chunk and name: its bytes, and when they were stored.
type Blobs = HashMap<(NamespaceId, ChunkId, BlobName), (Vec<u8>, i64)>;

/// The host's clock, in Unix seconds: `SystemTime` natively, and `Date.now()` in a
/// Worker, which has no `SystemTime`.
pub fn now() -> i64 {
    #[cfg(target_arch = "wasm32")]
    {
        (js_sys::Date::now() / 1000.0) as i64
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("after 1970")
            .as_secs() as i64
    }
}

impl BlobStore for MemoryBlobs {
    async fn put(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
        bytes: Vec<u8>,
    ) -> io::Result<BlobName> {
        let name = BlobName::random()?;
        self.stored
            .lock()
            .expect("not poisoned")
            .insert((namespace, id, name.clone()), (bytes, now()));
        Ok(name)
    }

    async fn get(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
        name: &BlobName,
    ) -> io::Result<Option<Vec<u8>>> {
        let stored = self.stored.lock().expect("not poisoned");
        Ok(stored
            .get(&(namespace, id, name.clone()))
            .map(|(bytes, _)| bytes.clone()))
    }

    async fn delete(&self, namespace: NamespaceId, id: ChunkId, name: &BlobName) -> io::Result<()> {
        self.stored
            .lock()
            .expect("not poisoned")
            .remove(&(namespace, id, name.clone()));
        Ok(())
    }

    async fn list(&self, namespace: NamespaceId) -> io::Result<Vec<StoredBlob>> {
        let stored = self.stored.lock().expect("not poisoned");
        Ok(stored
            .iter()
            .filter(|((ns, _, _), _)| *ns == namespace)
            .map(|((ns, id, name), (_, at))| StoredBlob {
                namespace: *ns,
                id: *id,
                name: name.clone(),
                stored_at: *at,
            })
            .collect())
    }

    async fn remove_interrupted(&self, _before: i64) -> io::Result<usize> {
        Ok(0) // A write here is whole or absent.
    }
}
