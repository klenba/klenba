//! Chunk bytes, behind a trait so they can live somewhere other than local disk.

use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};

use klenba_core::{ChunkId, NamespaceId};

/// Stores chunk envelopes. Which chunks exist is the database's business: a blob
/// store only holds bytes, and callers install and delete under the namespace write lock.
pub trait BlobStore: Clone + Send + Sync + 'static {
    /// Bytes written durably but not yet visible under a chunk's name.
    type Temp: Send + 'static;

    fn write_temp(&self, bytes: Vec<u8>) -> impl Future<Output = io::Result<Self::Temp>> + Send;
    /// Makes a temp blob visible as the chunk, atomically.
    fn install(
        &self,
        temp: Self::Temp,
        namespace: NamespaceId,
        id: ChunkId,
    ) -> impl Future<Output = io::Result<()>> + Send;
    fn get(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
    ) -> impl Future<Output = io::Result<Option<Vec<u8>>>> + Send;
    fn delete(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
    ) -> impl Future<Output = io::Result<()>> + Send;
}

/// Chunks as files: `<root>/<namespace>/<first two hex digits>/<chunk id>`.
///
/// Every write goes to a temp file first, is fsynced, then renamed into place and the
/// directory fsynced, so a chunk's name never refers to partial bytes, even after a crash.
#[derive(Clone)]
pub struct DiskBlobStore {
    root: PathBuf,
}

/// A written, fsynced file waiting to be installed. Removed if dropped uninstalled.
pub struct TempBlob {
    path: Option<PathBuf>,
}

impl Drop for TempBlob {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl DiskBlobStore {
    pub fn new(root: impl Into<PathBuf>) -> DiskBlobStore {
        DiskBlobStore { root: root.into() }
    }

    fn path(&self, namespace: NamespaceId, id: ChunkId) -> PathBuf {
        let hex = id.to_hex();
        self.root.join(namespace.to_hex()).join(&hex[..2]).join(hex)
    }

    fn temp_dir(&self) -> PathBuf {
        self.root.join("tmp")
    }
}

fn sync_dir(dir: &Path) -> io::Result<()> {
    std::fs::File::open(dir)?.sync_all()
}

fn random_name() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("operating system random number generator failed");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(io::Error::other)?
}

impl BlobStore for DiskBlobStore {
    type Temp = TempBlob;

    async fn write_temp(&self, bytes: Vec<u8>) -> io::Result<TempBlob> {
        let dir = self.temp_dir();
        blocking(move || {
            std::fs::create_dir_all(&dir)?;
            let path = dir.join(random_name());
            let temp = TempBlob {
                path: Some(path.clone()),
            };
            let mut file = std::fs::File::create_new(&path)?;
            io::Write::write_all(&mut file, &bytes)?;
            file.sync_all()?;
            Ok(temp)
        })
        .await
    }

    async fn install(
        &self,
        mut temp: TempBlob,
        namespace: NamespaceId,
        id: ChunkId,
    ) -> io::Result<()> {
        let target = self.path(namespace, id);
        blocking(move || {
            let dir = target.parent().expect("chunk paths have a parent");
            std::fs::create_dir_all(dir)?;
            let from = temp.path.take().expect("temp blob not yet installed");
            std::fs::rename(&from, &target)?;
            sync_dir(dir)
        })
        .await
    }

    async fn get(&self, namespace: NamespaceId, id: ChunkId) -> io::Result<Option<Vec<u8>>> {
        let path = self.path(namespace, id);
        match tokio::fs::read(path).await {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn delete(&self, namespace: NamespaceId, id: ChunkId) -> io::Result<()> {
        let path = self.path(namespace, id);
        blocking(move || match std::fs::remove_file(&path) {
            Ok(()) => sync_dir(path.parent().expect("chunk paths have a parent")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids() -> (NamespaceId, ChunkId) {
        (
            NamespaceId::from_bytes([1; 16]),
            ChunkId::from_bytes([0xab; 32]),
        )
    }

    #[tokio::test]
    async fn round_trip_and_layout() {
        let dir = tempfile::tempdir().unwrap();
        let store = DiskBlobStore::new(dir.path());
        let (ns, id) = ids();
        let temp = store.write_temp(b"envelope".to_vec()).await.unwrap();
        store.install(temp, ns, id).await.unwrap();
        assert_eq!(store.get(ns, id).await.unwrap(), Some(b"envelope".to_vec()));
        let expected = dir.path().join(ns.to_hex()).join("ab").join(id.to_hex());
        assert!(expected.is_file());
        assert_eq!(
            std::fs::read_dir(dir.path().join("tmp")).unwrap().count(),
            0
        );
    }

    #[tokio::test]
    async fn nothing_is_visible_before_install() {
        let dir = tempfile::tempdir().unwrap();
        let store = DiskBlobStore::new(dir.path());
        let (ns, id) = ids();
        let temp = store.write_temp(b"partial".to_vec()).await.unwrap();
        assert_eq!(store.get(ns, id).await.unwrap(), None);
        drop(temp);
        assert_eq!(
            std::fs::read_dir(dir.path().join("tmp")).unwrap().count(),
            0,
            "temp removed"
        );
        assert_eq!(store.get(ns, id).await.unwrap(), None);
    }

    #[tokio::test]
    async fn delete_and_missing() {
        let dir = tempfile::tempdir().unwrap();
        let store = DiskBlobStore::new(dir.path());
        let (ns, id) = ids();
        store.delete(ns, id).await.unwrap();
        let temp = store.write_temp(b"x".to_vec()).await.unwrap();
        store.install(temp, ns, id).await.unwrap();
        store.delete(ns, id).await.unwrap();
        assert_eq!(store.get(ns, id).await.unwrap(), None);
    }
}
