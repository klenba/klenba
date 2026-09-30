//! Fetching the content of a phase's downloads ahead of its steps.
//!
//! The steps still run one at a time, in order, with their records: only the downloads
//! run ahead, up to [`AHEAD`] files at a time, each into its own temporary file, sharing
//! the run's transfer slots. A step takes its file when it gets there. A file no step
//! takes, and every fetch still running when the prefetcher is dropped, is stopped and
//! its temporary file removed; `recover` clears anything a crash left. Each temporary
//! file is created before its fetch starts, so a fetch that is still running when it is
//! stopped only ever writes to the file it was given, never creates one after the
//! removal.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use klenba_core::keys::NamespaceKeys;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

use super::model::Content;
use super::transfer::{ChunkSource, download, new_download};
use crate::error::{Error, Result};

/// Files fetched ahead of the step being run.
pub const AHEAD: usize = 8;

/// A download a step will want: the step's index among its phase's steps.
pub struct Wanted {
    pub index: usize,
    pub content: Content,
    pub mtime_ns: i64,
}

/// A fetch under way: stopped, and its file removed, when dropped before it is kept.
struct Running {
    path: Option<PathBuf>,
    task: JoinHandle<Result<()>>,
}

impl Running {
    /// The finished file, no longer removed on drop.
    fn keep(mut self) -> PathBuf {
        self.path.take().expect("kept once")
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
        if let Some(path) = self.path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub struct Prefetch<S: ChunkSource> {
    source: S,
    keys: Arc<NamespaceKeys>,
    slots: Arc<Semaphore>,
    root: PathBuf,
    waiting: VecDeque<Wanted>,
    running: BTreeMap<usize, Running>,
}

impl<S: ChunkSource> Prefetch<S> {
    /// Starts fetching `wanted`, in order, into `.klenba/tmp` under the folder `root`.
    pub fn new(
        source: S,
        keys: Arc<NamespaceKeys>,
        slots: Arc<Semaphore>,
        root: PathBuf,
        wanted: Vec<Wanted>,
    ) -> Prefetch<S> {
        let mut prefetch = Prefetch {
            source,
            keys,
            slots,
            root,
            waiting: wanted.into(),
            running: BTreeMap::new(),
        };
        prefetch.top_up();
        prefetch
    }

    /// Starts the next fetches, up to [`AHEAD`] under way.
    fn top_up(&mut self) {
        while self.running.len() < AHEAD {
            let Some(Wanted {
                index,
                content,
                mtime_ns,
            }) = self.waiting.pop_front()
            else {
                return;
            };
            let running = match new_download(&self.root) {
                Ok((path, file)) => {
                    let (source, keys, slots, target) = (
                        self.source.clone(),
                        self.keys.clone(),
                        self.slots.clone(),
                        path.clone(),
                    );
                    Running {
                        path: Some(path),
                        task: tokio::spawn(async move {
                            download(&source, &keys, &slots, file, &target, &content, mtime_ns)
                                .await
                        }),
                    }
                }
                Err(e) => Running {
                    path: None,
                    task: tokio::spawn(async move { Err(e) }),
                },
            };
            self.running.insert(index, running);
        }
    }

    /// The downloaded file for step `index`, waiting for it if needed. Downloads for
    /// earlier steps that were never taken (those steps were skipped) are stopped and
    /// removed. A failed download gives its error here, when its step is reached.
    pub async fn take(&mut self, index: usize) -> Result<PathBuf> {
        let skipped: Vec<usize> = self.running.range(..index).map(|(i, _)| *i).collect();
        for i in skipped {
            self.running.remove(&i);
        }
        while self.waiting.front().is_some_and(|w| w.index < index) {
            self.waiting.pop_front();
        }
        if !self.running.contains_key(&index) {
            self.top_up();
        }
        let mut running = self
            .running
            .remove(&index)
            .expect("only steps that download take a download");
        self.top_up();
        let finished = (&mut running.task)
            .await
            .map_err(|e| Error::other(format!("a download stopped: {e}")))?;
        finished.map(|()| running.keep())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use klenba_core::ChunkId;
    use klenba_core::chunking::{Chunker, encrypt_chunk};
    use klenba_core::types::ChunkRef;

    use super::*;
    use crate::sync::testing::test_keys;
    use crate::sync::transfer::slots;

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

    /// Real envelopes, each answered after a delay, counting how many are out at once.
    #[derive(Clone)]
    struct Fake {
        envelopes: Arc<HashMap<ChunkId, Vec<u8>>>,
        failing: Option<ChunkId>,
        out: Arc<AtomicUsize>,
        most_out: Arc<AtomicUsize>,
    }

    impl ChunkSource for Fake {
        async fn fetch(&self, id: ChunkId) -> Result<Vec<u8>> {
            let _out = Out::start(&self.out, &self.most_out);
            tokio::time::sleep(Duration::from_millis(20)).await;
            if self.failing == Some(id) {
                let mut bad = self.envelopes[&id].clone();
                let last = bad.len() - 1;
                bad[last] ^= 1;
                return Ok(bad);
            }
            Ok(self.envelopes[&id].clone())
        }
    }

    struct World {
        _dir: tempfile::TempDir,
        root: PathBuf,
        keys: Arc<NamespaceKeys>,
        files: Vec<(Vec<u8>, Content)>,
        fake: Fake,
    }

    /// `count` small files, of one chunk each.
    fn world(count: usize) -> World {
        let dir = tempfile::tempdir().unwrap();
        let keys = Arc::new(test_keys());
        let mut envelopes = HashMap::new();
        let mut files = Vec::new();
        for n in 0..count {
            let data = format!("file number {n}").into_bytes();
            let mut cut = Vec::new();
            let mut chunker = Chunker::new(&keys);
            chunker.update(&data, |chunk| cut.push(chunk));
            chunker.finish(|chunk| cut.push(chunk));
            let mut chunks = Vec::new();
            for chunk in cut {
                envelopes.insert(chunk.id, encrypt_chunk(&keys, &chunk));
                chunks.push(ChunkRef {
                    id: chunk.id,
                    encrypted_len: 0,
                });
            }
            let content = Content {
                size: data.len() as u64,
                exec: false,
                chunks,
            };
            files.push((data, content));
        }
        World {
            root: dir.path().to_owned(),
            _dir: dir,
            keys,
            files,
            fake: Fake {
                envelopes: Arc::new(envelopes),
                failing: None,
                out: Arc::default(),
                most_out: Arc::default(),
            },
        }
    }

    fn start(w: &World, fake: Fake) -> Prefetch<Fake> {
        let wanted = w
            .files
            .iter()
            .enumerate()
            .map(|(i, (_, content))| Wanted {
                index: i * 2, // steps in between download nothing
                content: content.clone(),
                mtime_ns: 0,
            })
            .collect();
        Prefetch::new(fake, w.keys.clone(), slots(), w.root.clone(), wanted)
    }

    fn downloads_left(w: &World) -> usize {
        std::fs::read_dir(w.root.join(".klenba/tmp")).map_or(0, |d| d.count())
    }

    #[tokio::test]
    async fn files_arrive_whole_and_several_at_a_time() {
        let w = world(20);
        let mut ahead = start(&w, w.fake.clone());
        for (i, (data, _)) in w.files.iter().enumerate() {
            let path = ahead.take(i * 2).await.unwrap();
            assert_eq!(&std::fs::read(&path).unwrap(), data);
            std::fs::remove_file(path).unwrap();
        }
        let most = w.fake.most_out.load(Ordering::SeqCst);
        assert!(most > 1, "several files at once, not one after another");
        assert!(most <= AHEAD);
        drop(ahead);
        assert_eq!(downloads_left(&w), 0);
    }

    #[tokio::test]
    async fn an_error_waits_for_its_step() {
        let w = world(5);
        let failing = w.files[3].1.chunks[0].id;
        let mut ahead = start(
            &w,
            Fake {
                failing: Some(failing),
                ..w.fake.clone()
            },
        );
        for i in 0..3 {
            ahead.take(i * 2).await.unwrap();
        }
        let err = ahead.take(6).await.unwrap_err();
        assert!(err.to_string().contains("failed its check"), "{err}");
    }

    /// Dropped just as its downloads start on other threads, a prefetcher still leaves
    /// nothing behind: no download creates its file after the drop removed it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn nothing_is_left_when_dropped_as_downloads_start() {
        let w = world(8);
        for _ in 0..300 {
            let ahead = start(&w, w.fake.clone());
            tokio::task::yield_now().await;
            drop(ahead);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(downloads_left(&w), 0);
    }

    #[tokio::test]
    async fn skipped_and_unfinished_downloads_are_removed() {
        let w = world(12);
        let mut ahead = start(&w, w.fake.clone());
        // Steps 0 and 2 were skipped: taking step 4 removes theirs.
        let kept = ahead.take(4).await.unwrap();
        assert!(kept.exists());
        // Stopping part way: everything else fetched or fetching goes.
        drop(ahead);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(downloads_left(&w), 1, "only the file that was taken");
        assert_eq!(
            w.fake.out.load(Ordering::SeqCst),
            0,
            "nothing left downloading"
        );
    }
}
