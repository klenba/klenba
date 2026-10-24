//! One `klenba sync`: unlock, check the folder, put back what a stopped run left stashed,
//! pull, scan, plan, guard, apply, and report. If the server refused a change because
//! another device changed the same entry meanwhile, it goes round again (up to three
//! times), so the other device's change is merged by the same rules.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use klenba_core::EntryId;
use klenba_core::keys::{KeyBundle, NamespaceKeys};
use klenba_core::metadata::EntryKind;

use super::apply::{Applied, Applier};
use super::folder::folder_of;
use super::lock;
use super::meter::Meter;
use super::model::SyncedTree;
use super::plan::{
    DiskStep, FolderState, Matched, Plan, PlanInput, check_folder, deletions, held, match_local,
    needs_confirmation, paths, plan,
};
use super::pull::pull;
use super::scan::{SkipReason, Skipped, disk_path, is_ignored, read_content, scan};
use super::skipped::{self, NotSynced};
use super::state::{State, state_path};
use crate::account::{self, blocking};
use crate::config::Paths;
use crate::error::{Error, ErrorKind, Result};
use crate::keystore::KeyStore;
use crate::prompt::Prompt;

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Go ahead with a run that deletes many entries, without asking.
    pub allow_deletes: bool,
    /// For tests: stop right after this many actions took effect, before recording the
    /// last, as a crash would.
    #[doc(hidden)]
    pub stop_after: Option<usize>,
}

/// What a run did, for the summary.
#[derive(Debug, Clone, Default)]
pub struct Report {
    pub folder: PathBuf,
    pub uploaded: usize,
    pub downloaded: usize,
    pub deleted_here: usize,
    pub deleted_there: usize,
    pub moved: usize,
    /// Conflicted copies made, as paths in the folder.
    pub conflicts: Vec<String>,
    /// What was left out, each with why: invalid names, links, unreadable files, steps
    /// that could not be done. Anything here makes the run fail.
    pub skipped: Vec<NotSynced>,
    /// Files that changed while they were read; the next run syncs them.
    pub busy: Vec<String>,
    /// Entries on the server whose metadata could not be read; never applied.
    pub unreadable: usize,
    /// How many files were read to find their content (unchanged ones are not).
    pub files_read: usize,
}

impl Report {
    /// Whether anything was left out for an error.
    pub fn failed(&self) -> bool {
        !self.skipped.is_empty()
    }

    fn add(&mut self, applied: Applied) {
        self.uploaded += applied.uploaded;
        self.downloaded += applied.downloaded;
        self.deleted_here += applied.deleted_here;
        self.deleted_there += applied.deleted_there;
        self.moved += applied.moved;
        self.skipped.extend(applied.skipped);
    }

    /// One line of counts, then one line per conflicted copy and busy file, and one per
    /// reason items were skipped for, or with `every_skipped`, one per skipped item.
    pub fn lines(&self, every_skipped: bool) -> Vec<String> {
        let mut parts = Vec::new();
        let mut count = |n: usize, what: &str| {
            if n > 0 {
                parts.push(format!("{n} {what}"));
            }
        };
        count(self.uploaded, "uploaded");
        count(self.downloaded, "downloaded");
        count(self.moved, "moved");
        count(self.deleted_here, "deleted here");
        count(self.deleted_there, "deleted on the server");
        let mut lines = vec![if parts.is_empty() {
            "Everything is up to date.".to_owned()
        } else {
            format!("Synced: {}.", parts.join(", "))
        }];
        for copy in &self.conflicts {
            lines.push(format!(
                "Conflicted copy: {copy} (both sides changed it; both versions are kept)"
            ));
        }
        for busy in &self.busy {
            lines.push(format!(
                "{busy}: changing while being read; will sync next time"
            ));
        }
        if self.unreadable > 0 {
            lines.push(format!(
                "{} entries on the server could not be read and were left alone",
                self.unreadable
            ));
        }
        if every_skipped {
            lines.extend(self.skipped.iter().map(NotSynced::line));
        } else {
            lines.extend(skipped::summarize(&self.skipped));
        }
        lines
    }
}

/// The account's namespace keys, unlocked with this device's master key.
/// The namespace's keys, from the bundle the server holds: checked against the master key,
/// so the server cannot have changed it, and against the generation this computer last
/// unlocked, so it cannot be an older one. Answers the bundle's generation too.
async fn namespace_keys(session: &account::Session) -> Result<(NamespaceKeys, u64)> {
    let account = session.client.account().await?;
    let bundle = KeyBundle::decode(&account.bundle)
        .map_err(|e| Error::other(format!("the account's key bundle cannot be read: {e}")))?;
    account::checked_generation(&session.config, &bundle)?;
    let key = bundle
        .namespace_key(&session.secrets.master_key(), session.config.namespace_id)
        .map_err(|e| Error::other(format!("the account's keys cannot be unlocked: {e}")))?;
    Ok((key.subkeys(), bundle.generation))
}

/// What the folder looks like, before anything is done.
fn folder_state(folder: &Path) -> FolderState {
    let meta = match std::fs::metadata(folder) {
        Ok(meta) if meta.is_dir() => meta,
        Ok(_) => return FolderState::Unreadable,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return FolderState::Missing,
        Err(_) => return FolderState::Unreadable,
    };
    let Ok(entries) = std::fs::read_dir(folder) else {
        return FolderState::Unreadable;
    };
    let empty = entries.flatten().all(|e| {
        e.file_name()
            .to_str()
            .is_some_and(|name| is_ignored(name, true))
    });
    FolderState::Present {
        empty,
        identity: (meta.dev(), meta.ino()),
    }
}

fn identity_text((dev, ino): (u64, u64)) -> String {
    format!("{dev}:{ino}")
}

fn identity_of(text: &str) -> Option<(u64, u64)> {
    let (dev, ino) = text.split_once(':')?;
    Some((dev.parse().ok()?, ino.parse().ok()?))
}

/// A signed-in computer's sync, kept open across runs: the session, the account's keys and
/// the state database. `klenba sync` opens one for a single run; the daemon keeps one.
pub struct Syncer {
    paths: Paths,
    session: account::Session,
    /// Shared with the tasks that download and decrypt ahead of a run's steps.
    keys: Arc<NamespaceKeys>,
    folder: PathBuf,
    state: State,
}

impl Syncer {
    pub async fn open(paths: &Paths, store: Arc<dyn KeyStore>) -> Result<Syncer> {
        let session = account::session(paths, store).await?;
        let (keys, generation) = namespace_keys(&session).await?;
        account::remember_generation(paths, &session.config, generation)?;
        let keys = Arc::new(keys);
        let folder = folder_of(&session.config)?;
        let state = State::open(&state_path(paths)).await?;
        Ok(Syncer {
            paths: paths.clone(),
            session,
            keys,
            folder,
            state,
        })
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    pub fn session(&self) -> &account::Session {
        &self.session
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn keys(&self) -> &NamespaceKeys {
        &self.keys
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    /// Where the changes feed was last read up to.
    pub async fn cursor(&self) -> Result<u64> {
        self.state.cursor().await
    }

    /// Waits for any other run on this computer (the daemon's, or another `klenba sync`)
    /// to finish, and keeps others out until the turn is dropped.
    pub async fn turn(&self, prompt: &mut (dyn Prompt + Send)) -> Result<lock::Held> {
        lock::take_sync_lock(&self.paths, &mut || {
            prompt.say("Waiting for the background sync to finish...");
        })
        .await
    }

    /// One run: recover, pull, scan, plan, guard, apply, report, in its own turn.
    pub async fn run(&self, options: &Options, prompt: &mut (dyn Prompt + Send)) -> Result<Report> {
        let turn = self.turn(prompt).await?;
        self.run_in_turn(&turn, options, prompt).await
    }

    /// One run, in a turn already taken, so several runs and other work can share it.
    pub async fn run_in_turn(
        &self,
        _turn: &lock::Held,
        options: &Options,
        prompt: &mut (dyn Prompt + Send),
    ) -> Result<Report> {
        let device = &self.session.config.device_name;
        let meter = Arc::new(Meter::new(prompt.shows_progress()));
        let ran = run(
            &self.session,
            &self.keys,
            &self.folder,
            device,
            &self.state,
            options,
            prompt,
            &meter,
        )
        .await;
        meter.finish();
        let mut report = ran?;
        report.folder = self.folder.clone();
        Ok(report)
    }

    pub async fn close(self) {
        self.state.close().await;
    }
}

/// Syncs this computer's folder with the server, once.
pub async fn sync(
    paths: &Paths,
    store: Arc<dyn KeyStore>,
    options: &Options,
    prompt: &mut (dyn Prompt + Send),
) -> Result<Report> {
    let syncer = Syncer::open(paths, store).await?;
    let result = syncer.run(options, prompt).await;
    syncer.close().await;
    result
}

#[allow(clippy::too_many_arguments)]
async fn run(
    session: &account::Session,
    keys: &Arc<NamespaceKeys>,
    folder: &Path,
    device: &str,
    state: &State,
    options: &Options,
    prompt: &mut (dyn Prompt + Send),
    meter: &Arc<Meter>,
) -> Result<Report> {
    let namespace = session.config.namespace_id;
    let mut synced = state.synced().await?;
    let recorded = state
        .meta("folder_identity")
        .await?
        .and_then(|t| identity_of(&t));
    let before = folder_state(folder);
    check_folder(before, synced.len(), recorded).map_err(|e| Error::new(ErrorKind::Folder, e))?;
    // The work directory for downloads and moves in progress, on the same disk as the
    // folder so its renames are atomic.
    let work = super::apply::tmp_dir(folder);
    std::fs::create_dir_all(&work)
        .map_err(|e| Error::other(format!("cannot create {}: {e}", work.display())))?;

    let mut report = Report::default();
    let mut confirmed = options.allow_deletes;
    for _ in 0..3 {
        let mut applier = Applier {
            root: folder,
            client: &session.client,
            namespace,
            keys,
            state,
            synced,
            slots: super::transfer::slots(),
            stop_after: None,
            actions: 0,
            after_action: None,
            meter: meter.clone(),
        };
        let stuck = applier.recover().await?;
        if !stuck.is_empty() {
            return Err(Error::new(
                ErrorKind::Folder,
                format!(
                    "an earlier sync stopped while moving {}, and it cannot go back in place; move it \
                     back into the folder yourself, then sync again",
                    stuck.join(", ")
                ),
            ));
        }
        synced = applier.synced;

        report.unreadable = pull(&session.client, namespace, keys, state).await?.len();
        // Scanning the folder and reading what changed, which can take minutes, run on a
        // blocking thread: the daemon answers its signals and its watcher meanwhile.
        let (back, matched, read) = {
            let (folder, keys, meter) = (folder.to_owned(), keys.clone(), meter.clone());
            let synced = std::mem::take(&mut synced);
            blocking(move || {
                let (matched, read) = scan_and_read(&folder, &synced, &keys, &meter)?;
                Ok((synced, matched, read))
            })
            .await?
        };
        synced = back;
        report.busy.extend(read.busy);
        report.files_read += read.files_read;

        let remote = state.remote().await?;
        let date = chrono::Local::now().format("%Y-%m-%d").to_string();
        let mut unread = read.unread;
        let (plan, holding) = loop {
            let ids: Vec<EntryId> = unread.iter().map(|(id, _)| *id).collect();
            let holding = held(&read.found_skipped, &ids, &synced, &matched.local);
            let plan = plan(
                PlanInput {
                    local: matched.local.clone(),
                    synced: &synced,
                    remote: &remote,
                    device,
                    date: &date,
                    held: holding.entries.clone(),
                },
                &mut EntryId::random,
            )?;
            let more: Vec<_> = unreadable_targets(folder, &plan, &synced)
                .into_iter()
                .filter(|(id, _)| !ids.contains(id))
                .collect();
            if more.is_empty() {
                break (plan, holding);
            }
            unread.extend(more);
        };
        // What was left out, a held item saying the server keeps it.
        let found = read.found_skipped.iter().enumerate();
        report.skipped.extend(
            found
                .filter(|(_, s)| s.reason != SkipReason::Busy)
                .map(|(i, s)| match holding.items.contains(&i) {
                    true => s.not_synced().kept(),
                    false => s.not_synced(),
                }),
        );
        report.skipped.extend(unread.into_iter().map(
            |(id, line)| match synced.contains_key(&id) {
                true => line.kept(),
                false => line,
            },
        ));

        let doomed = deletions(&plan, &synced);
        if !confirmed && needs_confirmation(doomed.len(), synced.len()) {
            confirm(prompt, &doomed)?;
            confirmed = true;
        }

        let target_paths = paths(&plan.target);
        let mut applier = Applier {
            root: folder,
            client: &session.client,
            namespace,
            keys,
            state,
            synced,
            slots: super::transfer::slots(),
            stop_after: options.stop_after,
            actions: 0,
            after_action: None,
            meter: meter.clone(),
        };
        let applied = applier.apply(&plan).await?;
        synced = applier.synced;
        let raced = applied.raced;
        report.add(applied);
        report.conflicts.extend(
            plan.conflicts
                .iter()
                .filter_map(|c| target_paths.get(&c.copy))
                .map(|p| p.join("/")),
        );
        if raced == 0 {
            break;
        }
    }

    if let FolderState::Present { identity, .. } = folder_state(folder) {
        state
            .set_meta("folder_identity", &identity_text(identity))
            .await?;
    }
    Ok(report)
}

/// What reading the folder found, besides the items themselves.
#[derive(Default)]
struct Read {
    busy: Vec<String>,
    files_read: usize,
    /// What the scan skipped, for the planner to hold.
    found_skipped: Vec<Skipped>,
    /// Files found whose contents could not be read, each with its report line: held
    /// when synced, unlike busy ones.
    unread: Vec<(EntryId, NotSynced)>,
}

/// Scans the folder, matches what is there to the synced entries, and reads the content
/// of every file that needs it.
fn scan_and_read(
    folder: &Path,
    synced: &SyncedTree,
    keys: &NamespaceKeys,
    meter: &Meter,
) -> Result<(Matched, Read)> {
    let found = scan(folder)?;
    let mut read = Read {
        found_skipped: found.skipped,
        ..Read::default()
    };
    let mut matched = match_local(&found.items, synced, &mut EntryId::random);
    for (id, path) in &matched.needs_content {
        let view = matched.local.get_mut(id).expect("matched");
        match read_content(&disk_path(folder, path), keys) {
            Ok(Some((content, fingerprint))) => {
                meter.read(content.size);
                view.node.content = Some(content);
                view.fingerprint = fingerprint;
                read.files_read += 1;
            }
            Ok(None) => read.busy.push(path.join("/")),
            Err(e) => read.unread.push((
                *id,
                NotSynced::new(path.join("/"), format!("not synced, {e}")),
            )),
        }
    }
    Ok((matched, read))
}

/// The synced files the plan would replace or delete that this computer cannot read, each
/// with its report line. They are held rather than written over (sync-safety, *Skipped
/// items are never deleted*). Only these are tried: an unchanged file is never read, and
/// opening every one would cost each scan a call per file.
fn unreadable_targets(
    folder: &Path,
    plan: &Plan,
    synced: &SyncedTree,
) -> Vec<(EntryId, NotSynced)> {
    plan.disk
        .iter()
        .chain(&plan.downloads)
        .filter_map(|step| match step {
            DiskStep::Delete {
                id,
                path,
                kind: EntryKind::File,
                ..
            }
            | DiskStep::Download { id, path, .. }
                if synced.contains_key(id) =>
            {
                Some((*id, path))
            }
            _ => None,
        })
        .filter_map(|(id, path)| {
            let disk = disk_path(folder, path);
            match std::fs::File::open(&disk) {
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Some((
                    id,
                    NotSynced::new(
                        path.join("/"),
                        format!("not synced, cannot read {}: {e}", disk.display()),
                    ),
                )),
                _ => None,
            }
        })
        .collect()
}

/// Asks before a run that deletes many entries, at a terminal; refuses otherwise.
fn confirm(prompt: &mut dyn Prompt, doomed: &[String]) -> Result<()> {
    let n = doomed.len();
    if !prompt.interactive() {
        return Err(Error::new(
            ErrorKind::NeedsConfirmation,
            format!(
                "this sync would delete {n} files and folders (such as {}), so nothing was changed; \
                 run `klenba sync --allow-deletes` to go ahead",
                doomed
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    }
    prompt.say(&format!(
        "This sync would delete {n} files and folders, here or on the server:"
    ));
    for path in doomed.iter().take(20) {
        prompt.say(&format!("  {path}"));
    }
    if n > 20 {
        prompt.say(&format!("  and {} more", n - 20));
    }
    let answer = prompt.line(&format!("Delete these {n} files and folders? [y/N] "))?;
    if matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
        Ok(())
    } else {
        Err(Error::new(ErrorKind::Aborted, "nothing was changed"))
    }
}
