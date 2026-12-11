//! Carrying out a plan. The planner decided everything; this does it, in its order, with
//! the checks only the moment of doing can make (is the file still what was scanned, is
//! the place still free), and records progress as [`Progress`] says, some of it ahead of
//! the rename it describes. A step that cannot be done is skipped and reported: the next
//! run picks it up.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{ErrorKind as IoKind, Read, Seek, SeekFrom};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use klenba_core::chunking::{Chunk, chunk_id, encrypt_chunk};
use klenba_core::envelope::OVERHEAD;
use klenba_core::keys::NamespaceKeys;
use klenba_core::metadata::{EntryKind, EntryMetadata};
use klenba_core::naming::name_tag;
use klenba_core::{ChunkId, EntryId, NamespaceId};
use klenba_protocol::limits::MAX_OPS_PER_COMMIT;
use klenba_protocol::{Op, OpResult};
use tokio::sync::Semaphore;
use tokio::task::{JoinError, JoinSet};

use super::meter::Meter;
use super::model::{Content, Fingerprint, Node, SyncedTree};
use super::plan::{
    DiskStep, Plan, Progress, Record, Recovered, STASH_PREFIX, ServerStep, StashDisk, StepKind,
    recover_stashes, recovery_records, stash_slot,
};
use super::prefetch::{Prefetch, Wanted};
use super::scan::{WORK_DIR, disk_path, fingerprint, is_ignored};
use super::skipped::NotSynced;
use super::state::State;
use super::transfer::ServerChunks;
use crate::account::blocking;
use crate::api::Client;
use crate::error::{Error, ErrorKind, Result};

/// What carrying out a plan did.
#[derive(Debug, Default)]
pub struct Applied {
    /// Files whose content went to the server.
    pub uploaded: usize,
    /// Files whose content came from the server.
    pub downloaded: usize,
    pub deleted_here: usize,
    pub deleted_there: usize,
    pub moved: usize,
    /// Steps that could not be done, and why. The next run tries again.
    pub skipped: Vec<NotSynced>,
    /// Operations the server refused because the entry changed on it meanwhile.
    pub raced: usize,
}

/// The folder's work directory for downloads in progress and stashed items.
pub fn tmp_dir(root: &Path) -> PathBuf {
    root.join(WORK_DIR).join("tmp")
}

pub(crate) fn io_error(what: &Path, e: std::io::Error) -> Error {
    Error::other(format!("{}: {e}", what.display()))
}

fn shown(path: &[String]) -> String {
    path.join("/")
}

fn stat(path: &Path) -> Option<Fingerprint> {
    fs::symlink_metadata(path).ok().map(|m| fingerprint(&m))
}

fn present(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn is_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

/// Whether every folder above `path` is a real folder, so that nothing placed at `path`
/// goes through a symbolic link to somewhere outside the sync folder.
fn parents_are_folders(root: &Path, path: &[String]) -> bool {
    (1..path.len()).all(|n| is_folder(&disk_path(root, &path[..n])))
}

/// Moves `from` to `to` without ever replacing something at `to`: a file by linking it
/// there first (which fails if the name is taken), a folder after checking.
fn move_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.is_dir() {
        if present(to) {
            return Err(std::io::Error::new(
                IoKind::AlreadyExists,
                "something is already there",
            ));
        }
        fs::rename(from, to)
    } else {
        fs::hard_link(from, to)?;
        fs::remove_file(from)
    }
}

/// The outcome of one chunk upload.
fn uploaded(done: std::result::Result<Result<()>, JoinError>) -> Result<()> {
    done.map_err(|e| Error::other(format!("an upload stopped: {e}")))?
}

pub struct Applier<'a> {
    pub root: &'a Path,
    pub client: &'a Client,
    pub namespace: NamespaceId,
    pub keys: &'a Arc<NamespaceKeys>,
    pub state: &'a State,
    /// The synced tree as recorded so far.
    pub synced: SyncedTree,
    /// The run's transfer slots, shared by every download and upload.
    pub slots: Arc<Semaphore>,
    /// For tests: stop right after this many actions took effect, before recording the last.
    pub stop_after: Option<usize>,
    pub actions: usize,
    /// For tests: called with each action's number right after it took effect, before it
    /// is recorded, as `stop_after` would stop there.
    pub after_action: Option<Box<dyn FnMut(usize) + Send + Sync + 'a>>,
    /// What a person at a terminal sees of the run's progress.
    pub meter: Arc<Meter>,
}

impl Applier<'_> {
    /// Counts an action that just took effect, tells the test hook, and stops the run there
    /// if asked to.
    fn tick(&mut self) -> Result<()> {
        self.actions += 1;
        if let Some(after) = self.after_action.as_mut() {
            after(self.actions);
        }
        if self.stop_after == Some(self.actions) {
            return Err(Error::new(
                ErrorKind::Aborted,
                "stopped on purpose after an action",
            ));
        }
        Ok(())
    }

    fn abs(&self, path: &[String]) -> PathBuf {
        disk_path(self.root, path)
    }

    /// Writes records to the database, then to the tree in memory.
    async fn write(&mut self, records: Vec<(EntryId, Record)>) -> Result<()> {
        if records.is_empty() {
            return Ok(());
        }
        self.state.record(&records).await?;
        self.remember(records);
        Ok(())
    }

    fn remember(&mut self, records: Vec<(EntryId, Record)>) {
        remember(&mut self.synced, records);
    }

    /// The fingerprint to record for `id`, whose item is `node` at `at`. A file's is the one
    /// it was read or written as, so that an edit since is a change to the next run; a
    /// folder's, which only finds it by its inode, is the disk's now.
    fn recorded(
        &self,
        progress: &Progress<'_>,
        id: EntryId,
        node: &Node,
        at: &Path,
    ) -> Option<Fingerprint> {
        if node.is_dir() {
            stat(at)
        } else {
            progress.fingerprint(id)
        }
    }

    /// Records progress for `id`, with its item at its place in the folder.
    async fn record(&mut self, progress: &Progress<'_>, id: EntryId) -> Result<()> {
        let fingerprint = progress
            .on_disk(id)
            .and_then(|(node, path)| self.recorded(progress, id, &node, &self.abs(&path)));
        let records = progress.record(id, &self.synced, fingerprint);
        self.write(records).await
    }

    /// Carries out `plan`: the disk's moves, deletions and new items; the commits; then
    /// new content for files in place. Anything still stashed at the end is put back.
    pub async fn apply(&mut self, plan: &Plan) -> Result<Applied> {
        let mut progress = Progress::new(plan);
        let mut out = Applied::default();
        for id in progress.without_steps() {
            self.record(&progress, id).await?;
        }
        let mut ahead = self.prefetch(plan, &plan.disk);
        for (index, step) in plan.disk.iter().enumerate() {
            self.disk_step(plan, &mut progress, step, (index, &mut ahead), &mut out)
                .await?;
        }
        drop(ahead);
        self.commit(plan, &mut progress, &mut out).await?;
        let mut ahead = self.prefetch(plan, &plan.downloads);
        for (index, step) in plan.downloads.iter().enumerate() {
            self.disk_step(plan, &mut progress, step, (index, &mut ahead), &mut out)
                .await?;
        }
        drop(ahead);
        let stuck = self.recover().await?;
        out.skipped.extend(
            stuck
                .into_iter()
                .map(|p| NotSynced::new(p, "left where it was moved aside; see below")),
        );
        Ok(out)
    }

    /// Starts fetching the content of the downloads among `steps`, ahead of them.
    fn prefetch(&self, plan: &Plan, steps: &[DiskStep]) -> Prefetch<ServerChunks> {
        let wanted = steps
            .iter()
            .enumerate()
            .filter_map(|(index, step)| {
                let (DiskStep::Create { id, .. } | DiskStep::Download { id, .. }) = step else {
                    return None;
                };
                let target = plan.target.get(id)?;
                Some(Wanted {
                    index,
                    content: target.content.clone()?,
                    mtime_ns: target.mtime_ns,
                })
            })
            .collect();
        let source = ServerChunks {
            client: self.client.clone(),
            namespace: self.namespace,
        };
        Prefetch::new(
            source,
            self.keys.clone(),
            self.slots.clone(),
            self.root.to_path_buf(),
            wanted,
        )
    }

    /// One step. `ahead` has its phase's downloads, fetched ahead: this step's is at
    /// `index`, the step's place in its phase.
    async fn disk_step(
        &mut self,
        plan: &Plan,
        progress: &mut Progress<'_>,
        step: &DiskStep,
        (index, ahead): (usize, &mut Prefetch<ServerChunks>),
        out: &mut Applied,
    ) -> Result<()> {
        match step {
            DiskStep::Stash { id, from, .. } => {
                let record = plan.stash_record(*id).expect("the plan stashes it");
                self.state.put_stash(&record).await?;
                let slot = self.abs(&stash_slot(*id));
                let at = slot.join(from.last().expect("below the root"));
                let moved =
                    fs::create_dir_all(&slot).and_then(|()| fs::rename(self.abs(from), &at));
                match moved {
                    Ok(()) => {
                        self.tick()?;
                        progress.disk_done(step);
                        self.record(progress, *id).await?;
                    }
                    Err(e) => {
                        let _ = fs::remove_dir(&slot);
                        self.state.record_unstashed(&[], *id).await?;
                        out.skipped.push(NotSynced::new(
                            shown(from),
                            format!("could not be moved ({e})"),
                        ));
                    }
                }
            }
            DiskStep::Delete {
                id,
                path,
                kind,
                fingerprint: scanned,
            } => {
                let abs = self.abs(path);
                let removed = match kind {
                    EntryKind::File => match stat(&abs) {
                        None => Ok(()),
                        Some(now) if now != *scanned => {
                            Err("it changed after it was scanned".to_owned())
                        }
                        Some(_) => fs::remove_file(&abs).map_err(|e| e.to_string()),
                    },
                    EntryKind::Dir => remove_folder_if_empty(&abs),
                };
                match removed {
                    Ok(()) => {
                        self.tick()?;
                        progress.disk_done(step);
                        self.record(progress, *id).await?;
                        out.deleted_here += 1;
                    }
                    Err(why) => out.skipped.push(NotSynced::new(
                        shown(path),
                        format!("not deleted here, {why}"),
                    )),
                }
            }
            DiskStep::Unstash { id, name, to } => {
                let at = self.abs(&stash_slot(*id)).join(name);
                let dest = self.abs(to);
                let parent_ok = parents_are_folders(self.root, to);
                if !parent_ok || present(&dest) {
                    // Left stashed; put back at the end of the run.
                    out.skipped
                        .push(NotSynced::new(shown(to), "something else is there now"));
                    return Ok(());
                }
                // Recorded ahead of the rename, which keeps the inode.
                progress.disk_done(step);
                let fingerprint = progress
                    .on_disk(*id)
                    .and_then(|(node, _)| self.recorded(progress, *id, &node, &at));
                let records = progress.record(*id, &self.synced, fingerprint);
                self.write(records).await?;
                match move_no_replace(&at, &dest) {
                    Ok(()) => {
                        self.tick()?;
                        let _ = fs::remove_dir(self.abs(&stash_slot(*id)));
                        self.state.record_unstashed(&[], *id).await?;
                        out.moved += 1;
                    }
                    Err(e) => out.skipped.push(NotSynced::new(
                        shown(to),
                        format!("could not be moved there ({e})"),
                    )),
                }
            }
            DiskStep::Create { id, to } => {
                let target = &plan.target[id];
                let dest = self.abs(to);
                if !parents_are_folders(self.root, to) {
                    out.skipped.push(NotSynced::new(
                        shown(to),
                        "not downloaded, the folder it belongs in is not a folder here",
                    ));
                    return Ok(());
                }
                if present(&dest) {
                    out.skipped.push(NotSynced::new(
                        shown(to),
                        "not downloaded, something new is there",
                    ));
                    return Ok(());
                }
                match &target.content {
                    None => {
                        if let Err(e) = fs::create_dir(&dest) {
                            out.skipped.push(NotSynced::new(
                                shown(to),
                                format!("could not be created ({e})"),
                            ));
                            return Ok(());
                        }
                    }
                    Some(_) => {
                        let tmp = ahead.take(index).await?;
                        let placed = self.about_to_place(progress, *id, &tmp).await?;
                        if let Err(e) = move_no_replace(&tmp, &dest) {
                            let _ = fs::remove_file(&tmp);
                            out.skipped
                                .push(NotSynced::new(shown(to), format!("not downloaded ({e})")));
                            return Ok(());
                        }
                        progress.placed(*id, placed);
                        out.downloaded += 1;
                        self.meter.downloaded();
                    }
                }
                self.tick()?;
                progress.disk_done(step);
                self.record(progress, *id).await?;
            }
            DiskStep::Download {
                id,
                path,
                fingerprint: scanned,
            } => {
                let dest = self.abs(path);
                if stat(&dest) != Some(*scanned) {
                    out.skipped.push(NotSynced::new(
                        shown(path),
                        "changed while syncing; will sync next time",
                    ));
                    return Ok(());
                }
                let tmp = ahead.take(index).await?;
                let placed = self.about_to_place(progress, *id, &tmp).await?;
                if stat(&dest) != Some(*scanned) {
                    let _ = fs::remove_file(&tmp);
                    out.skipped.push(NotSynced::new(
                        shown(path),
                        "changed while syncing; will sync next time",
                    ));
                    return Ok(());
                }
                fs::rename(&tmp, &dest).map_err(|e| io_error(&dest, e))?;
                progress.placed(*id, placed);
                self.tick()?;
                out.downloaded += 1;
                self.meter.downloaded();
                progress.disk_done(step);
                self.record(progress, *id).await?;
            }
            DiskStep::SetExec { id, path, exec } => {
                let abs = self.abs(path);
                let changed = fs::symlink_metadata(&abs).and_then(|m| {
                    let mode = m.permissions().mode();
                    let mode = if *exec {
                        mode | ((mode & 0o444) >> 2)
                    } else {
                        mode & !0o111
                    };
                    fs::set_permissions(&abs, fs::Permissions::from_mode(mode))
                });
                match changed {
                    Ok(()) => {
                        self.tick()?;
                        progress.disk_done(step);
                        self.record(progress, *id).await?;
                    }
                    Err(e) => out.skipped.push(NotSynced::new(
                        shown(path),
                        format!("mode not changed ({e})"),
                    )),
                }
            }
        }
        Ok(())
    }

    /// Records the inode a create or download is about to put in place. Returns the
    /// fingerprint of the file at `tmp`, which the rename keeps.
    async fn about_to_place(
        &mut self,
        progress: &Progress<'_>,
        id: EntryId,
        tmp: &Path,
    ) -> Result<Fingerprint> {
        let placed = fingerprint(&fs::symlink_metadata(tmp).map_err(|e| io_error(tmp, e))?);
        let hint = progress.about_to_place(id, &self.synced, placed.inode);
        self.write(hint.into_iter().collect()).await?;
        Ok(placed)
    }

    /// The server steps, in batches, each preceded by the chunks its content needs.
    async fn commit(
        &mut self,
        plan: &Plan,
        progress: &mut Progress<'_>,
        out: &mut Applied,
    ) -> Result<()> {
        let mut revs: HashMap<EntryId, u64> =
            plan.remote.iter().map(|(id, r)| (*id, r.rev)).collect();
        let mut failed: HashSet<EntryId> = HashSet::new();
        for batch in plan.server.chunks(MAX_OPS_PER_COMMIT) {
            self.upload_content(batch, progress, &mut failed, out)
                .await?;
            let mut predicted = revs.clone();
            let mut sent: Vec<&ServerStep> = Vec::new();
            let mut ops = Vec::new();
            for step in batch.iter().filter(|s| !failed.contains(&s.node.id)) {
                ops.push(self.op(step, &mut predicted)?);
                sent.push(step);
            }
            if ops.is_empty() {
                continue;
            }
            let results = self.client.commit(self.namespace, ops).await?;
            self.tick()?;
            for (step, result) in sent.iter().zip(results) {
                let id = step.node.id;
                match result {
                    OpResult::Ok { rev, .. } => {
                        revs.insert(id, rev);
                        progress.server_done(step, rev);
                        match step.kind {
                            StepKind::Create | StepKind::Update if step.node.content.is_some() => {
                                out.uploaded += 1
                            }
                            StepKind::Delete => out.deleted_there += 1,
                            _ => {}
                        }
                    }
                    OpResult::Conflict { .. } => {
                        out.raced += 1;
                        failed.insert(id);
                    }
                }
            }
            let ids: Vec<EntryId> = sent
                .iter()
                .map(|s| s.node.id)
                .collect::<HashSet<_>>()
                .into_iter()
                .collect();
            for id in ids {
                self.record(progress, id).await?;
            }
        }
        Ok(())
    }

    fn op(&self, step: &ServerStep, revs: &mut HashMap<EntryId, u64>) -> Result<Op> {
        let n = &step.node;
        let metadata = match &n.content {
            Some(c) => EntryMetadata::file(n.name.clone(), c.size, n.mtime_ns, c.exec),
            None => EntryMetadata::dir(n.name.clone(), n.mtime_ns),
        };
        let seal = |rev: u64| {
            metadata
                .encrypt(self.keys, n.id, rev)
                .map_err(|e| Error::other(format!("could not encrypt {}: {e}", n.name)))
        };
        let chunks = || {
            n.content
                .iter()
                .flat_map(|c| c.chunks.iter().copied().map(Into::into))
                .collect()
        };
        let base = revs.get(&n.id).copied().unwrap_or(0);
        let op = match step.kind {
            StepKind::Create => {
                revs.insert(n.id, 1);
                Op::Create {
                    entry_id: n.id,
                    parent_id: n.parent,
                    kind: n.kind,
                    name_tag: name_tag(self.keys, n.parent, &n.name),
                    encrypted_metadata: seal(1)?,
                    chunks: chunks(),
                }
            }
            StepKind::Update => {
                revs.insert(n.id, base + 1);
                Op::Update {
                    entry_id: n.id,
                    base_rev: base,
                    kind: n.kind,
                    encrypted_metadata: seal(base + 1)?,
                    chunks: chunks(),
                }
            }
            StepKind::Move => {
                revs.insert(n.id, base + 1);
                Op::Move {
                    entry_id: n.id,
                    base_rev: base,
                    kind: n.kind,
                    parent_id: n.parent,
                    name_tag: name_tag(self.keys, n.parent, &n.name),
                    encrypted_metadata: seal(base + 1)?,
                }
            }
            StepKind::Delete => Op::Delete {
                entry_id: n.id,
                base_rev: base,
            },
        };
        Ok(op)
    }

    /// Uploads the chunks the server lacks for the content in `batch`, reading them again
    /// from the files. A file that no longer holds what was planned is left out of the
    /// batch (`failed`) and synced next time.
    async fn upload_content(
        &self,
        batch: &[ServerStep],
        progress: &Progress<'_>,
        failed: &mut HashSet<EntryId>,
        out: &mut Applied,
    ) -> Result<()> {
        let with_content: Vec<&ServerStep> = batch
            .iter()
            .filter(|s| matches!(s.kind, StepKind::Create | StepKind::Update))
            .filter(|s| {
                s.node
                    .content
                    .as_ref()
                    .is_some_and(|c| !c.chunks.is_empty())
            })
            .collect();
        let ids: Vec<ChunkId> = with_content
            .iter()
            .flat_map(|s| {
                s.node
                    .content
                    .iter()
                    .flat_map(|c| c.chunks.iter().map(|r| r.id))
            })
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let mut missing: HashSet<ChunkId> = HashSet::new();
        for part in ids.chunks(1000) {
            missing.extend(self.client.missing_chunks(self.namespace, part).await?);
        }
        // Uploads run while the files are read; the batch waits for them all before it is
        // committed, and dropping the set stops any still running.
        let mut uploads = JoinSet::new();
        for step in with_content {
            let content = step.node.content.as_ref().expect("filtered");
            if !content.chunks.iter().any(|c| missing.contains(&c.id)) {
                continue;
            }
            let Some((_, path)) = progress.on_disk(step.node.id) else {
                failed.insert(step.node.id);
                out.skipped.push(NotSynced::new(
                    step.node.name.clone(),
                    "not uploaded, it is not in the folder",
                ));
                continue;
            };
            match self
                .upload_file(&self.abs(&path), content, &mut missing, &mut uploads)
                .await?
            {
                true => {}
                false => {
                    failed.insert(step.node.id);
                    out.skipped.push(NotSynced::new(
                        shown(&path),
                        "changed while syncing; will sync next time",
                    ));
                }
            }
        }
        while let Some(done) = uploads.join_next().await {
            uploaded(done)?;
        }
        Ok(())
    }

    /// Starts uploading the chunks in `missing` that the file at `path` holds, each taking
    /// one of the run's slots. The scan already found where each chunk is: it begins where
    /// the one before it ends. So only those chunks are read again, on a blocking thread,
    /// and each must still have its ID. Returns whether the file still has the planned
    /// size and those chunks; one that changed is synced next time, as its fingerprint
    /// then differs too.
    async fn upload_file(
        &self,
        path: &Path,
        content: &Content,
        missing: &mut HashSet<ChunkId>,
        uploads: &mut JoinSet<Result<()>>,
    ) -> Result<bool> {
        let opened = {
            let (path, size) = (path.to_owned(), content.size);
            blocking(move || {
                Ok(File::open(&path)
                    .ok()
                    .filter(|f| f.metadata().is_ok_and(|m| m.len() == size)))
            })
            .await?
        };
        let Some(file) = opened else {
            return Ok(false);
        };
        let file = Arc::new(std::sync::Mutex::new(file));
        let mut offset = 0u64;
        for chunk in &content.chunks {
            let len = u64::from(chunk.encrypted_len).saturating_sub(OVERHEAD as u64);
            let at = offset;
            offset += len;
            // Each chunk once, however many times it is in this file or others; one this
            // file turns out not to hold is left for another that does.
            if !missing.contains(&chunk.id) {
                continue;
            }
            let slot = self
                .slots
                .clone()
                .acquire_owned()
                .await
                .expect("a sync's slots are never closed");
            let (file, keys, id) = (file.clone(), self.keys.clone(), chunk.id);
            let sealed = blocking(move || {
                let mut file = file.lock().unwrap_or_else(|e| e.into_inner());
                let mut data = vec![0u8; len as usize];
                let read = file
                    .seek(SeekFrom::Start(at))
                    .and_then(|_| file.read_exact(&mut data));
                Ok((read.is_ok() && chunk_id(&keys, &data) == id)
                    .then(|| encrypt_chunk(&keys, &Chunk { id, data })))
            })
            .await?;
            let Some(envelope) = sealed else {
                return Ok(false);
            };
            missing.remove(&id);
            let (client, namespace, meter) =
                (self.client.clone(), self.namespace, self.meter.clone());
            uploads.spawn(async move {
                let _slot = slot;
                let bytes = envelope.len() as u64;
                client.upload_chunk(namespace, id, envelope).await?;
                meter.uploaded(bytes);
                Ok(())
            });
            // Failures show as soon as they happen, not only at the end.
            while let Some(done) = uploads.try_join_next() {
                uploaded(done)?;
            }
        }
        Ok(true)
    }

    /// Puts back whatever a run left stashed, and clears downloads left half done.
    /// Returns where the items that could not be put anywhere are.
    pub async fn recover(&mut self) -> Result<Vec<String>> {
        recover(self.root, self.state, &mut self.synced).await
    }
}

/// Applies records to the synced tree in memory.
fn remember(synced: &mut SyncedTree, records: Vec<(EntryId, Record)>) {
    for (id, record) in records {
        match record {
            Record::Put(row) => {
                synced.insert(id, row);
            }
            Record::Remove => {
                synced.remove(&id);
            }
        }
    }
}

/// Puts back whatever a run left stashed, and clears downloads left half done, on the
/// disk and in the sync state alone: no server, so logout can do it too (`account`).
/// `synced` is the synced tree, kept up to date with what goes back. Returns where the
/// items that could not be put anywhere are.
pub async fn recover(root: &Path, state: &State, synced: &mut SyncedTree) -> Result<Vec<String>> {
    let tmp = tmp_dir(root);
    if let Ok(entries) = fs::read_dir(&tmp) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with("dl-") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    let stashes = state.stashes().await?;
    if stashes.is_empty() {
        return Ok(Vec::new());
    }
    let mut disk = RealDisk { root };
    let (recovered, stuck) = recover_stashes(&stashes, &mut disk);
    for Recovered {
        id,
        place,
        at_destination,
    } in &recovered
    {
        let stash = stashes
            .iter()
            .find(|s| s.id == *id)
            .expect("recovered from stashes");
        let inode = fs::symlink_metadata(disk_path(root, place))
            .map_err(|e| io_error(&disk_path(root, place), e))?
            .ino();
        let records = recovery_records(stash, synced, inode, *at_destination);
        state.record_unstashed(&records, *id).await?;
        remember(synced, records);
        let _ = fs::remove_dir(disk_path(root, &stash_slot(*id)));
    }
    // Rows whose item is no longer stashed (moved before the run stopped).
    for stash in &stashes {
        if !stuck.contains(&stash.id) && !recovered.iter().any(|r| r.id == stash.id) {
            state.record_unstashed(&[], stash.id).await?;
            let _ = fs::remove_dir(disk_path(root, &stash_slot(stash.id)));
        }
    }
    Ok(stuck
        .iter()
        .map(|id| {
            let mut slot = stash_slot(*id);
            slot.extend(
                stashes
                    .iter()
                    .find(|s| s.id == *id)
                    .and_then(|s| s.from.last().cloned()),
            );
            disk_path(root, &slot).display().to_string()
        })
        .collect())
}

/// Removes a folder whose contents all went, along with any junk the scan ignores.
fn remove_folder_if_empty(path: &Path) -> std::result::Result<(), String> {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(e) if e.kind() == IoKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    let mut junk = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        match name.to_str() {
            Some(name)
                if is_ignored(name, false) && entry.file_type().is_ok_and(|t| t.is_file()) =>
            {
                junk.push(entry.path())
            }
            _ => return Err("something new is in it".into()),
        }
    }
    for file in junk {
        fs::remove_file(&file).map_err(|e| e.to_string())?;
    }
    fs::remove_dir(path).map_err(|e| e.to_string())
}

/// The real folder, for putting stashed items back.
struct RealDisk<'a> {
    root: &'a Path,
}

impl StashDisk for RealDisk<'_> {
    fn kind(&self, path: &[String]) -> Option<EntryKind> {
        let meta = fs::symlink_metadata(disk_path(self.root, path)).ok()?;
        Some(if meta.is_dir() {
            EntryKind::Dir
        } else {
            EntryKind::File
        })
    }

    fn is_empty_folder(&self, path: &[String]) -> bool {
        fs::read_dir(disk_path(self.root, path)).is_ok_and(|mut e| e.next().is_none())
    }

    fn make_folder(&mut self, path: &[String]) -> std::result::Result<(), String> {
        fs::create_dir(disk_path(self.root, path)).map_err(|e| e.to_string())
    }

    fn remove_folder(&mut self, path: &[String]) -> std::result::Result<(), String> {
        fs::remove_dir(disk_path(self.root, path)).map_err(|e| e.to_string())
    }

    fn rename(&mut self, from: &[String], to: &[String]) -> std::result::Result<(), String> {
        move_no_replace(&disk_path(self.root, from), &disk_path(self.root, to))
            .map_err(|e| e.to_string())
    }
}

/// Whether `name` in `.klenba/tmp` is a stash slot.
pub fn is_stash_slot(name: &str) -> bool {
    name.starts_with(STASH_PREFIX)
}
