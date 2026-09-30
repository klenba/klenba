//! Running `klenba restore` and `klenba history`: all in one turn with the sync, so the
//! background sync never runs in between.
//!
//! ```text
//! restore: sync -> fetch the history -> plan -> show, ask -> commit -> sync
//! ```

use std::collections::HashMap;
use std::sync::Arc;

use klenba_core::keys::NamespaceKeys;
use klenba_core::metadata::{EntryKind, EntryMetadata};
use klenba_core::naming::name_tag;
use klenba_protocol::{ChunkRef, DeviceId, Op, OpResult};

use super::fetch::fetch;
use super::model::Revision;
use super::plan::{Plan, Step, Summary, Target, plan, shown};
use super::show::{below_folder, listing};
use crate::config::Paths;
use crate::error::{Error, ErrorKind, Result};
use crate::keystore::KeyStore;
use crate::prompt::Prompt;
use crate::sync::run::{Options, Report, Syncer};
use crate::time::format_time;

/// Operations per commit: the server's limit.
const BATCH: usize = 1000;

/// What a restore did.
#[derive(Debug, Clone, Default)]
pub struct Restore {
    /// What the plan was, as shown before asking.
    pub summary: Summary,
    /// How many steps took effect.
    pub done: usize,
    /// Paths the server refused because they changed meanwhile, each with why.
    pub refused: Vec<String>,
    /// The sync after the restore, which brought the result into the folder.
    pub sync: Option<Report>,
}

/// The account's history, brought up to date, in one turn with the sync.
pub async fn history(
    paths: &Paths,
    store: Arc<dyn KeyStore>,
    prompt: &mut (dyn Prompt + Send),
) -> Result<Vec<Revision>> {
    let syncer = Syncer::open(paths, store).await?;
    let result = async {
        let _turn = syncer.turn(prompt).await?;
        refresh(&syncer).await
    }
    .await;
    syncer.close().await;
    result
}

/// What `klenba history [path]` prints. `arg` is on the command line, absolute or relative
/// to `cwd`; without it, the whole folder.
pub async fn show(
    paths: &Paths,
    store: Arc<dyn KeyStore>,
    arg: Option<&std::path::Path>,
    cwd: &std::path::Path,
    all: bool,
    prompt: &mut (dyn Prompt + Send),
) -> Result<Vec<String>> {
    let syncer = Syncer::open(paths, store).await?;
    let result = async {
        let path = match arg {
            Some(arg) => below_folder(syncer.folder(), cwd, arg)?,
            None => Vec::new(),
        };
        let _turn = syncer.turn(prompt).await?;
        let history = refresh(&syncer).await?;
        let names: HashMap<DeviceId, String> = syncer
            .session()
            .client
            .devices()
            .await?
            .devices
            .into_iter()
            .map(|d| (d.device_id, d.name))
            .collect();
        listing(&history, &path, &names, &format_time, all)
    }
    .await;
    syncer.close().await;
    result
}

async fn refresh(syncer: &Syncer) -> Result<Vec<Revision>> {
    let session = syncer.session();
    fetch(
        &session.client,
        session.config.namespace_id,
        syncer.keys(),
        syncer.state(),
    )
    .await?;
    syncer.state().history().await
}

/// What the restore is about to do, in words: the lines shown before asking.
pub fn describe(path: &[String], target: Target, summary: &Summary) -> Vec<String> {
    let what = match target {
        Target::Version(n) => format!("Restoring {} to version {n}", shown(path)),
        Target::Before(t) => format!("Restoring {} as it was at {}", shown(path), format_time(t)),
        Target::Last => format!("Restoring {} to its last version", shown(path)),
    };
    let mut parts = Vec::new();
    let mut count = |n: usize, one: &str, many: &str, rest: &str| {
        if n > 0 {
            parts.push(format!("{n} {} {rest}", if n == 1 { one } else { many }));
        }
    };
    count(summary.brought_back, "file", "files", "brought back");
    count(
        summary.put_back,
        "file",
        "files",
        "put back to an earlier version",
    );
    count(summary.folders, "folder", "folders", "brought back");
    count(
        summary.left_alone,
        "newer file",
        "newer files",
        "left alone",
    );
    let mut lines = vec![format!("{what}:")];
    if !parts.is_empty() {
        lines.push(format!("  {}.", parts.join(", ")));
    }
    for (p, why) in &summary.cannot {
        lines.push(format!("  {}: cannot be restored, {why}", shown(p)));
    }
    if summary.unreadable > 0 {
        lines.push(format!(
            "  {} items could not be read and are left alone",
            summary.unreadable
        ));
    }
    lines
}

/// Restores `path` (names below the folder root) to `target`, asking first unless `yes`.
pub async fn restore(
    paths: &Paths,
    store: Arc<dyn KeyStore>,
    path: &[String],
    target: Target,
    yes: bool,
    prompt: &mut (dyn Prompt + Send),
) -> Result<Restore> {
    let syncer = Syncer::open(paths, store).await?;
    let result = restore_with(&syncer, path, target, yes, prompt).await;
    syncer.close().await;
    result
}

async fn restore_with(
    syncer: &Syncer,
    path: &[String],
    target: Target,
    yes: bool,
    prompt: &mut (dyn Prompt + Send),
) -> Result<Restore> {
    let turn = syncer.turn(prompt).await?;
    // Local changes not yet on the server are saved as versions first, and the plan sees
    // them. A sync that stops here stops the restore, before anything changes.
    syncer
        .run_in_turn(&turn, &Options::default(), prompt)
        .await
        .map_err(|e| {
            Error::new(
                e.kind,
                format!(
                    "{e}; the restore needs a sync to finish first, so nothing was restored: \
                     run `klenba sync`, then restore again"
                ),
            )
        })?;
    let history = refresh(syncer).await?;
    let now_ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as i64);
    let plan = plan(&history, path, target, now_ns)?;
    for line in describe(path, target, &plan.summary) {
        prompt.say(&line);
    }
    let mut restore = Restore {
        summary: plan.summary.clone(),
        ..Restore::default()
    };
    if plan.steps.is_empty() {
        prompt.say("Nothing to restore: it is already as it was.");
        return Ok(restore);
    }
    if !yes {
        if !prompt.interactive() {
            return Err(Error::new(
                ErrorKind::NeedsConfirmation,
                "nothing was restored: run again with --yes to go ahead without being asked",
            ));
        }
        let answer = prompt.line("Go ahead? [y/N] ")?;
        if !matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
            return Err(Error::new(ErrorKind::Aborted, "nothing was restored"));
        }
    }
    commit(syncer, &plan, &mut restore).await?;
    restore.sync = Some(
        syncer
            .run_in_turn(&turn, &Options::default(), prompt)
            .await?,
    );
    Ok(restore)
}

/// The operation for one step, with its metadata sealed for the revision it will have.
fn op(keys: &NamespaceKeys, step: &Step) -> Result<Op> {
    let (restored, entry, rev) = match step {
        Step::PutBack {
            id,
            base_rev,
            restored,
            ..
        } => (restored, *id, base_rev + 1),
        Step::BringBack { id, restored, .. } => (restored, *id, 1),
    };
    let meta = match &restored.content {
        Some(c) => EntryMetadata::file(&restored.name, c.size, restored.mtime_ns, c.exec),
        None => EntryMetadata::dir(&restored.name, restored.mtime_ns),
    };
    let encrypted_metadata = meta
        .encrypt(keys, entry, rev)
        .map_err(|e| Error::other(format!("cannot seal the restored metadata: {e}")))?;
    let chunks: Vec<ChunkRef> = restored
        .content
        .iter()
        .flat_map(|c| c.chunks.iter().copied().map(Into::into))
        .collect();
    Ok(match step {
        Step::PutBack { base_rev, .. } => Op::Update {
            entry_id: entry,
            base_rev: *base_rev,
            kind: EntryKind::File,
            encrypted_metadata,
            chunks,
        },
        Step::BringBack { parent, .. } => Op::Create {
            entry_id: entry,
            parent_id: *parent,
            kind: restored.kind,
            name_tag: name_tag(keys, *parent, &restored.name),
            encrypted_metadata,
            chunks,
        },
    })
}

/// Commits the plan in batches, folders before their contents. A step the server refuses
/// (the path changed meanwhile) is reported; running the restore again re-plans it.
async fn commit(syncer: &Syncer, plan: &Plan, restore: &mut Restore) -> Result<()> {
    let session = syncer.session();
    let namespace = session.config.namespace_id;
    for batch in plan.steps.chunks(BATCH) {
        let ops = batch
            .iter()
            .map(|s| op(syncer.keys(), s))
            .collect::<Result<Vec<_>>>()?;
        let results = session.client.commit(namespace, ops).await?;
        for (step, result) in batch.iter().zip(results) {
            match result {
                OpResult::Ok { .. } => restore.done += 1,
                OpResult::Conflict { code, .. } => {
                    let path = match step {
                        Step::PutBack { path, .. } | Step::BringBack { path, .. } => path,
                    };
                    restore.refused.push(format!(
                        "{}: changed on the server meanwhile ({code:?}); run the restore again",
                        shown(path)
                    ));
                }
            }
        }
    }
    Ok(())
}
