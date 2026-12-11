//! Watching the folder: inotify on Linux, FSEvents on macOS. Events only say that
//! something changed; the cycle they start scans the whole folder, so a missed or merged
//! event costs nothing but time.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use notify::{EventKind, RecursiveMode, Watcher as _};
use tokio::sync::mpsc;

use crate::sync::scan::WORK_DIR;

/// What the watcher tells the daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Something in the folder changed (or the system dropped events): sync.
    Changed,
    /// The system will not watch every subfolder: fall back to scanning regularly.
    LimitReached,
    /// Watching failed some other way: sync, and watch again later.
    Failed(String),
}

pub struct Watcher {
    _inner: notify::RecommendedWatcher,
    events: mpsc::UnboundedReceiver<Event>,
    /// Set while a `Changed` is waiting to be taken, so a burst sends only one.
    pending: Arc<AtomicBool>,
}

/// Whether an event is about the folder's contents (not reads, not `.klenba`).
fn relevant(event: &notify::Event, works: &[PathBuf]) -> bool {
    if event.need_rescan() {
        return true;
    }
    if matches!(event.kind, EventKind::Access(_)) {
        return false;
    }
    event.paths.is_empty()
        || event
            .paths
            .iter()
            .any(|p| !works.iter().any(|w| p.starts_with(w)))
}

fn failure(error: &notify::Error) -> Event {
    match error.kind {
        notify::ErrorKind::MaxFilesWatch => Event::LimitReached,
        _ => Event::Failed(error.to_string()),
    }
}

impl Watcher {
    /// Starts watching `folder` and everything in it.
    pub fn start(folder: &Path) -> Result<Watcher, Event> {
        let (tx, events) = mpsc::unbounded_channel();
        let pending = Arc::new(AtomicBool::new(false));
        // macOS reports paths in their canonical form (`/private/var/...`), so compare with
        // that too.
        let works: Vec<PathBuf> = [
            Some(folder.to_path_buf()),
            std::fs::canonicalize(folder).ok(),
        ]
        .into_iter()
        .flatten()
        .map(|f| f.join(WORK_DIR))
        .collect();
        let handler = {
            let (tx, pending) = (tx.clone(), pending.clone());
            move |result: notify::Result<notify::Event>| {
                let event = match result {
                    Ok(event) if relevant(&event, &works) => Event::Changed,
                    Ok(_) => return,
                    Err(error) => failure(&error),
                };
                if event == Event::Changed && pending.swap(true, Ordering::AcqRel) {
                    return;
                }
                let _ = tx.send(event);
            }
        };
        let mut inner = notify::recommended_watcher(handler).map_err(|e| failure(&e))?;
        inner
            .watch(folder, RecursiveMode::Recursive)
            .map_err(|e| failure(&e))?;
        Ok(Watcher {
            _inner: inner,
            events,
            pending,
        })
    }

    /// The next thing the watcher has to say.
    pub async fn next(&mut self) -> Option<Event> {
        let event = self.events.recv().await?;
        if event == Event::Changed {
            self.pending.store(false, Ordering::Release);
        }
        Some(event)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    async fn within(watcher: &mut Watcher, wait: Duration) -> Option<Event> {
        tokio::time::timeout(wait, watcher.next())
            .await
            .ok()
            .flatten()
    }

    #[tokio::test]
    async fn changes_are_seen_and_the_work_directory_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join(".klenba/tmp")).unwrap();
        std::fs::create_dir_all(root.join("docs")).unwrap();
        let mut watcher = Watcher::start(root).unwrap();
        // FSEvents can report the folders just made after the watch has started, most
        // often on a busy machine, so wait until it is quiet before testing for quiet.
        for _ in 0..10 {
            if within(&mut watcher, Duration::from_millis(500))
                .await
                .is_none()
            {
                break;
            }
        }

        std::fs::write(root.join(".klenba/tmp/dl-1234"), b"downloading").unwrap();
        assert_eq!(
            within(&mut watcher, Duration::from_millis(700)).await,
            None,
            "the work directory is quiet"
        );

        std::fs::write(root.join("docs/new.txt"), b"hello").unwrap();
        assert_eq!(
            within(&mut watcher, Duration::from_secs(5)).await,
            Some(Event::Changed)
        );

        // A burst is one notice until the daemon takes it.
        for i in 0..50 {
            std::fs::write(root.join(format!("docs/f{i}.txt")), b"x").unwrap();
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(
            within(&mut watcher, Duration::from_secs(5)).await,
            Some(Event::Changed)
        );
        let mut more = 0;
        while within(&mut watcher, Duration::from_millis(300))
            .await
            .is_some()
        {
            more += 1;
        }
        assert!(more <= 3, "{more} more notices for one burst");

        // Reading files, as a cycle does, is not a change.
        let _ = std::fs::read(root.join("docs/new.txt")).unwrap();
        assert_eq!(within(&mut watcher, Duration::from_millis(700)).await, None);

        // Subfolders made after watching started are watched too.
        std::fs::create_dir(root.join("later")).unwrap();
        assert_eq!(
            within(&mut watcher, Duration::from_secs(5)).await,
            Some(Event::Changed)
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
        std::fs::write(root.join("later/deep.txt"), b"deep").unwrap();
        assert_eq!(
            within(&mut watcher, Duration::from_secs(5)).await,
            Some(Event::Changed)
        );
    }

    #[test]
    fn the_watch_limit_means_scanning_instead() {
        assert_eq!(
            failure(&notify::Error::new(notify::ErrorKind::MaxFilesWatch)),
            Event::LimitReached
        );
        assert!(matches!(
            failure(&notify::Error::generic("broken")),
            Event::Failed(_)
        ));
    }

    #[test]
    fn a_missing_folder_cannot_be_watched() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            Watcher::start(&dir.path().join("gone")),
            Err(Event::Failed(_))
        ));
    }
}
