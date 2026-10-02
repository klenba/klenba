//! Moving chunks several at a time. One limit, [`SLOTS`], is shared by everything a sync
//! run transfers: a chunk holds a slot from before its request until it is written (a
//! download) or has arrived (an upload), so at most that many are in memory or in flight.
//!
//! A file's chunks take their slots in order, so its oldest unwritten chunk always holds
//! one and can always finish: later chunks can never fill every slot while the first
//! waits for one.

use std::collections::VecDeque;
use std::fs::{self, File, FileTimes};
use std::future::Future;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use klenba_core::chunking::decrypt_chunk;
use klenba_core::keys::NamespaceKeys;
use klenba_core::types::ChunkRef;
use klenba_core::{ChunkId, EntryId, NamespaceId};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;

use super::apply::{io_error, tmp_dir};
use super::model::Content;
use crate::account::blocking;
use crate::api::Client;
use crate::error::{Error, Result};

/// Chunks in memory or in flight at once, for one sync run.
pub const SLOTS: usize = 8;

/// A sync run's slots.
pub fn slots() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(SLOTS))
}

/// Where chunk envelopes come from: the server, or a fake in tests.
pub trait ChunkSource: Clone + Send + Sync + 'static {
    fn fetch(&self, id: ChunkId) -> impl Future<Output = Result<Vec<u8>>> + Send;
}

/// The account's namespace on the server.
#[derive(Clone)]
pub struct ServerChunks {
    pub client: Client,
    pub namespace: NamespaceId,
}

impl ChunkSource for ServerChunks {
    async fn fetch(&self, id: ChunkId) -> Result<Vec<u8>> {
        Ok(self.client.download_chunk(self.namespace, id).await?)
    }
}

/// A task that is stopped when this is dropped, holding its chunk's slot.
struct Fetching {
    id: ChunkId,
    task: JoinHandle<Result<Vec<u8>>>,
    _slot: OwnedSemaphorePermit,
}

impl Drop for Fetching {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn slot(slots: &Arc<Semaphore>) -> OwnedSemaphorePermit {
    slots
        .clone()
        .acquire_owned()
        .await
        .expect("a sync's slots are never closed")
}

async fn finished(fetching: &mut Fetching) -> Result<Vec<u8>> {
    (&mut fetching.task)
        .await
        .map_err(|e| Error::other(format!("a download stopped: {e}")))?
}

/// Downloads `chunks` several at a time and hands each envelope to `write`, in order. A
/// chunk's slot is freed once `write` has taken it. The first error stops everything
/// still downloading.
pub async fn fetch_in_order<S: ChunkSource, W: Future<Output = Result<()>>>(
    source: &S,
    slots: &Arc<Semaphore>,
    chunks: &[ChunkRef],
    mut write: impl FnMut(ChunkId, Vec<u8>) -> W,
) -> Result<()> {
    let mut pending: VecDeque<Fetching> = VecDeque::new();
    for chunk in chunks {
        // This chunk's slot, writing the oldest finished chunk meanwhile.
        let slot = loop {
            let Some(oldest) = pending.front_mut() else {
                break slot(slots).await;
            };
            tokio::select! {
                biased;
                bytes = finished(oldest) => {
                    let done = pending.pop_front().expect("the oldest was there");
                    write(done.id, bytes?).await?;
                }
                slot = slot(slots) => break slot,
            }
        };
        let (source, id) = (source.clone(), chunk.id);
        pending.push_back(Fetching {
            id,
            task: tokio::spawn(async move { source.fetch(id).await }),
            _slot: slot,
        });
    }
    while let Some(mut oldest) = pending.pop_front() {
        let bytes = finished(&mut oldest).await?;
        write(oldest.id, bytes).await?;
    }
    Ok(())
}

/// A new, empty file for a download in `.klenba/tmp`, under a name no other uses.
pub fn new_download(root: &Path) -> Result<(PathBuf, File)> {
    let dir = tmp_dir(root);
    fs::create_dir_all(&dir).map_err(|e| io_error(&dir, e))?;
    let path = dir.join(format!("dl-{}", EntryId::random().to_hex()));
    let file = File::create(&path).map_err(|e| io_error(&path, e))?;
    Ok((path, file))
}

/// Downloads a file's chunks into `file`, the one at `path`, several at a time, each
/// decrypted and checked and written in order; then sets its mode and mtime and flushes
/// it to disk. Decrypting and writing run on a blocking thread, off the ones that serve
/// the daemon's signals and timers.
pub async fn download<S: ChunkSource>(
    source: &S,
    keys: &Arc<NamespaceKeys>,
    slots: &Arc<Semaphore>,
    file: File,
    path: &Path,
    content: &Content,
    mtime_ns: i64,
) -> Result<()> {
    let file = Arc::new(std::sync::Mutex::new(file));
    fetch_in_order(source, slots, &content.chunks, |id, envelope| {
        let (file, keys, path) = (file.clone(), keys.clone(), path.to_owned());
        blocking(move || {
            let data = decrypt_chunk(&keys, id, &envelope).map_err(|_| {
                Error::other(format!(
                    "a downloaded piece of {} failed its check",
                    path.display()
                ))
            })?;
            let mut file = file.lock().unwrap_or_else(|e| e.into_inner());
            file.write_all(&data).map_err(|e| io_error(&path, e))
        })
    })
    .await?;
    let (exec, path) = (content.exec, path.to_owned());
    blocking(move || {
        let file = file.lock().unwrap_or_else(|e| e.into_inner());
        let mode = if exec { 0o755 } else { 0o644 };
        file.set_permissions(fs::Permissions::from_mode(mode))
            .map_err(|e| io_error(&path, e))?;
        let mtime = UNIX_EPOCH + Duration::from_nanos(u64::try_from(mtime_ns).unwrap_or(0));
        file.set_times(FileTimes::new().set_modified(mtime))
            .map_err(|e| io_error(&path, e))?;
        file.sync_all().map_err(|e| io_error(&path, e))
    })
    .await
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::*;

    /// Counts a request out while it lives: an aborted request is dropped, and counted
    /// back in, like a finished one.
    struct Out(Arc<AtomicUsize>);

    impl Out {
        fn start(out: &Arc<AtomicUsize>, most: &AtomicUsize) -> Out {
            let now = out.fetch_add(1, Ordering::SeqCst) + 1;
            most.fetch_max(now, Ordering::SeqCst);
            Out(out.clone())
        }
    }

    impl Drop for Out {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// Chunks that answer after a delay each, counting how many are out at once.
    #[derive(Clone, Default)]
    struct Fake {
        delays: Arc<HashMap<ChunkId, u64>>,
        failing: Option<ChunkId>,
        out: Arc<AtomicUsize>,
        most_out: Arc<AtomicUsize>,
    }

    impl ChunkSource for Fake {
        async fn fetch(&self, id: ChunkId) -> Result<Vec<u8>> {
            let _out = Out::start(&self.out, &self.most_out);
            let delay = self.delays.get(&id).copied().unwrap_or(1);
            tokio::time::sleep(Duration::from_millis(delay)).await;
            if self.failing == Some(id) {
                return Err(Error::other("failed its check"));
            }
            Ok(id.as_bytes().to_vec())
        }
    }

    fn chunk(file: u8, n: u8) -> ChunkRef {
        let mut id = [file; 32];
        id[1] = n;
        ChunkRef {
            id: ChunkId::from_bytes(id),
            encrypted_len: 32,
        }
    }

    fn file(file: u8, count: u8) -> Vec<ChunkRef> {
        (0..count).map(|n| chunk(file, n)).collect()
    }

    /// Early chunks slow, later ones fast: they finish out of order.
    fn slow_first(chunks: &[ChunkRef]) -> HashMap<ChunkId, u64> {
        let n = chunks.len() as u64;
        chunks
            .iter()
            .enumerate()
            .map(|(i, c)| (c.id, 2 * (n - i as u64)))
            .collect()
    }

    /// Fetches `chunks`, checking each envelope is the chunk's own; returns the order written.
    async fn fetch(
        fake: &Fake,
        slots: &Arc<Semaphore>,
        chunks: &[ChunkRef],
    ) -> Result<Vec<ChunkId>> {
        let mut written = Vec::new();
        fetch_in_order(fake, slots, chunks, |id, bytes| {
            assert_eq!(bytes, id.as_bytes().to_vec());
            written.push(id);
            std::future::ready(Ok(()))
        })
        .await?;
        Ok(written)
    }

    #[tokio::test]
    async fn written_in_order_however_they_arrive() {
        let chunks = file(1, 30);
        let fake = Fake {
            delays: Arc::new(slow_first(&chunks)),
            ..Fake::default()
        };
        let slots = slots();
        let written = fetch(&fake, &slots, &chunks).await.unwrap();
        assert_eq!(written, chunks.iter().map(|c| c.id).collect::<Vec<_>>());
        let most = fake.most_out.load(Ordering::SeqCst);
        assert!(most > 1, "several at once");
        assert!(most <= SLOTS, "never more than the limit: {most}");
        assert_eq!(slots.available_permits(), SLOTS, "every slot given back");
    }

    #[tokio::test]
    async fn one_slot_is_enough() {
        let chunks = file(2, 10);
        let fake = Fake {
            delays: Arc::new(slow_first(&chunks)),
            ..Fake::default()
        };
        let one = Arc::new(Semaphore::new(1));
        let written = tokio::time::timeout(Duration::from_secs(10), fetch(&fake, &one, &chunks))
            .await
            .expect("no deadlock")
            .unwrap();
        assert_eq!(written.len(), 10);
    }

    #[tokio::test]
    async fn several_files_share_the_slots() {
        let files: Vec<Vec<ChunkRef>> = (1..=5).map(|f| file(f, 12)).collect();
        let delays: HashMap<ChunkId, u64> = files.iter().flat_map(|f| slow_first(f)).collect();
        let fake = Fake {
            delays: Arc::new(delays),
            ..Fake::default()
        };
        let slots = slots();
        let orders = Arc::new(Mutex::new(Vec::new()));
        let fetches: Vec<_> = files
            .iter()
            .cloned()
            .map(|chunks| {
                let (fake, slots, orders) = (fake.clone(), slots.clone(), orders.clone());
                tokio::spawn(async move {
                    let written = fetch(&fake, &slots, &chunks).await.unwrap();
                    assert_eq!(written, chunks.iter().map(|c| c.id).collect::<Vec<_>>());
                    orders.lock().unwrap().push(written.len());
                })
            })
            .collect();
        tokio::time::timeout(Duration::from_secs(10), async {
            for f in fetches {
                f.await.unwrap();
            }
        })
        .await
        .expect("no deadlock");
        assert_eq!(orders.lock().unwrap().len(), 5);
        assert!(fake.most_out.load(Ordering::SeqCst) <= SLOTS);
        assert_eq!(slots.available_permits(), SLOTS);
    }

    #[tokio::test]
    async fn the_first_error_stops_the_rest() {
        let chunks = file(3, 20);
        let fake = Fake {
            failing: Some(chunks[4].id),
            ..Fake::default()
        };
        let slots = slots();
        let err = fetch(&fake, &slots, &chunks).await.unwrap_err();
        assert!(err.to_string().contains("failed its check"), "{err}");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            fake.out.load(Ordering::SeqCst),
            0,
            "nothing left downloading"
        );
        assert_eq!(slots.available_permits(), SLOTS, "every slot given back");
    }
}
