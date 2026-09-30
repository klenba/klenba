//! Chunks as files: `<root>/<namespace>/<first two hex digits>/<chunk id>.<suffix>`, or
//! without the suffix for chunks stored before names existed.
//!
//! Every write goes to a temp file first, is fsynced, then renamed to its unique name and
//! the folder fsynced, so a name never refers to partial bytes, even after a crash.

use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use klenba_core::{ChunkId, NamespaceId};

use super::{BlobName, BlobStore, StoredBlob};

#[derive(Clone)]
pub struct DiskBlobStore {
    root: PathBuf,
}

const TEMP_DIR: &str = "tmp";

impl DiskBlobStore {
    pub fn new(root: impl Into<PathBuf>) -> DiskBlobStore {
        DiskBlobStore { root: root.into() }
    }

    fn path(&self, namespace: NamespaceId, id: ChunkId, name: &BlobName) -> PathBuf {
        let hex = id.to_hex();
        self.root
            .join(namespace.to_hex())
            .join(&hex[..2])
            .join(name.file_name(id))
    }

    fn temp_dir(&self) -> PathBuf {
        self.root.join(TEMP_DIR)
    }
}

fn sync_dir(dir: &Path) -> io::Result<()> {
    std::fs::File::open(dir)?.sync_all()
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(io::Error::other)?
}

fn modified_secs(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

/// The directories inside `dir`, or none if it is missing.
fn subdirectories(dir: &Path) -> io::Result<Vec<std::fs::DirEntry>> {
    match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .filter(|e| e.as_ref().map_or(true, |e| e.path().is_dir()))
            .collect(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

impl BlobStore for DiskBlobStore {
    async fn put(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
        bytes: Vec<u8>,
    ) -> io::Result<BlobName> {
        let name = BlobName::random();
        let (temp_dir, target) = (self.temp_dir(), self.path(namespace, id, &name));
        blocking(move || {
            std::fs::create_dir_all(&temp_dir)?;
            let BlobName::Suffix(suffix) = &name else {
                unreachable!("new names have a suffix")
            };
            let temp = temp_dir.join(suffix);
            let written = (|| {
                let mut file = std::fs::File::create_new(&temp)?;
                io::Write::write_all(&mut file, &bytes)?;
                file.sync_all()?;
                let dir = target.parent().expect("chunk paths have a parent");
                std::fs::create_dir_all(dir)?;
                std::fs::rename(&temp, &target)?;
                sync_dir(dir)
            })();
            if written.is_err() {
                let _ = std::fs::remove_file(&temp);
            }
            written.map(|()| name)
        })
        .await
    }

    async fn get(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
        name: &BlobName,
    ) -> io::Result<Option<Vec<u8>>> {
        match tokio::fs::read(self.path(namespace, id, name)).await {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn delete(&self, namespace: NamespaceId, id: ChunkId, name: &BlobName) -> io::Result<()> {
        let path = self.path(namespace, id, name);
        blocking(move || match std::fs::remove_file(&path) {
            Ok(()) => sync_dir(path.parent().expect("chunk paths have a parent")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        })
        .await
    }

    async fn list(&self) -> io::Result<Vec<StoredBlob>> {
        let root = self.root.clone();
        blocking(move || {
            let mut found = Vec::new();
            for ns_dir in subdirectories(&root)? {
                let Some(namespace) = ns_dir.file_name().to_str().and_then(NamespaceId::from_hex)
                else {
                    continue; // the temp folder, or something else
                };
                for prefix in subdirectories(&ns_dir.path())? {
                    for file in std::fs::read_dir(prefix.path())? {
                        let file = file?;
                        let Some((id, name)) = file.file_name().to_str().and_then(BlobName::parse)
                        else {
                            continue;
                        };
                        found.push(StoredBlob {
                            namespace,
                            id,
                            name,
                            stored_at: modified_secs(&file.metadata()?),
                        });
                    }
                }
            }
            Ok(found)
        })
        .await
    }

    async fn remove_interrupted(&self, before: i64) -> io::Result<usize> {
        let dir = self.temp_dir();
        blocking(move || {
            let entries = match std::fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
                Err(e) => return Err(e),
            };
            let mut removed = 0;
            for entry in entries {
                let entry = entry?;
                if modified_secs(&entry.metadata()?) < before {
                    std::fs::remove_file(entry.path())?;
                    removed += 1;
                }
            }
            Ok(removed)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blob::conformance;

    fn store() -> (DiskBlobStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        (DiskBlobStore::new(dir.path().join("chunks")), dir)
    }

    #[tokio::test]
    async fn conforms() {
        let (s, _dir) = store();
        conformance::run(s).await;
    }

    #[tokio::test]
    async fn layout() {
        let (s, dir) = store();
        let (ns, id) = (
            NamespaceId::from_bytes([1; 16]),
            ChunkId::from_bytes([0xab; 32]),
        );
        let name = s.put(ns, id, b"envelope".to_vec()).await.unwrap();
        let BlobName::Suffix(suffix) = &name else {
            panic!("new names have a suffix")
        };
        let expected = dir
            .path()
            .join("chunks")
            .join(ns.to_hex())
            .join("ab")
            .join(format!("{}.{suffix}", id.to_hex()));
        assert!(expected.is_file());
        assert_eq!(
            std::fs::read_dir(dir.path().join("chunks/tmp"))
                .unwrap()
                .count(),
            0,
            "nothing left in the temp folder"
        );
    }

    #[tokio::test]
    async fn chunks_from_before_names() {
        let (s, dir) = store();
        let (ns, id) = (
            NamespaceId::from_bytes([2; 16]),
            ChunkId::from_bytes([0xcd; 32]),
        );
        let old = dir
            .path()
            .join("chunks")
            .join(ns.to_hex())
            .join("cd")
            .join(id.to_hex());
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, b"from before").unwrap();
        assert_eq!(
            s.get(ns, id, &BlobName::Old).await.unwrap(),
            Some(b"from before".to_vec())
        );
        let listed = s.list().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!((listed[0].id, &listed[0].name), (id, &BlobName::Old));
        s.delete(ns, id, &BlobName::Old).await.unwrap();
        assert!(!old.exists());
    }

    #[tokio::test]
    async fn interrupted_writes_are_removed_once_old() {
        let (s, dir) = store();
        let temp = dir.path().join("chunks/tmp");
        std::fs::create_dir_all(&temp).unwrap();
        std::fs::write(temp.join("stale"), b"half").unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        assert_eq!(
            s.remove_interrupted(now - 60).await.unwrap(),
            0,
            "too young"
        );
        assert_eq!(s.remove_interrupted(now + 60).await.unwrap(), 1);
        assert_eq!(std::fs::read_dir(&temp).unwrap().count(), 0);
    }
}
