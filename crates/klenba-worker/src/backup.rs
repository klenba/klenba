//! The Worker's backups (the `server-admin` spec, "Backups on Cloudflare"): the move's
//! export of every object, sealed with the owner's backup key, and kept in the chunk
//! bucket beside the home server's.
//!
//! What is due, and what goes, are decided here from the bucket's listing alone, so the
//! decisions are tested natively. Taking one reads the Accounts object in one call, then
//! each namespace it names as of the moment its copy begins, page by page, in many short
//! calls. Each page is sealed as it comes, as version 3 of the backup format
//! (`klenba_core::backup::format`, a stream of segments), and stored as an R2 multipart
//! upload, so no step holds a whole namespace (`stream-the-worker-backups`, design D1 to
//! D5). Backups of version 2, the export sealed whole, are still restored.

use klenba_core::NamespaceId;
use klenba_core::backup::format::Sealer;
use klenba_core::backup::{self, BackupKey, format, name};
use klenba_protocol::ErrorCode;
use klenba_protocol::export::{
    AccountsImport, BackupCheck, BackupManifest, EXPORT_VERSION, Export, Imported, Restored,
};
use klenba_rules::error::{ApiError, ApiResult};
use worker::{Env, console_warn};
use zeroize::Zeroizing;

use crate::r2::{Objects, Upload};
use crate::storage::PageLimits;
use crate::stubs::{AccountsStub, NamespaceStub};
use crate::wire::internal;

/// The secret holding the backup key. Without it, the Worker takes no backups.
pub const BACKUP_KEY: &str = "KLENBA_BACKUP_KEY";

/// One of the Worker's backups in the bucket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    pub name: String,
    /// When it was taken, in Unix seconds.
    pub taken_at: i64,
    /// Its size in the bucket, in bytes.
    pub size: u64,
}

/// Where an Accounts object's backups go: `backups/` for the deployed Worker's,
/// `backups/<instance>/` for a test instance's, so tests sharing a bucket never see
/// each other's.
pub fn prefix(accounts: &str) -> String {
    match accounts.strip_prefix("accounts/") {
        Some(instance) => format!("backups/{instance}/"),
        None => "backups/".to_owned(),
    }
}

/// The bucket key of the backup called `name` under `prefix`.
pub fn object_key(prefix: &str, name: &str) -> String {
    format!("{prefix}{name}{}", name::WORKER_EXTENSION)
}

/// The Worker's own backups among the files listed under a prefix, by their names after
/// it and their sizes: newest first. The home server's, files in folders below, and
/// anything else are left out.
pub fn own(files: &[(String, u64)]) -> Vec<Stored> {
    let mut stored: Vec<Stored> = files
        .iter()
        .filter_map(|(file, size)| {
            let name = name::from_file(file, name::WORKER_EXTENSION)?;
            Some(Stored {
                name: name.to_owned(),
                taken_at: name::time_of(name)?,
                size: *size,
            })
        })
        .collect();
    stored.sort_by(|a, b| b.name.cmp(&a.name));
    stored
}

/// What the hourly check does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    /// No backup key is set: nothing at all.
    NoKey,
    /// The newest is less than a day old.
    NotDue,
    /// There is none, or the newest is more than a day old.
    Due,
}

/// The hourly check's decision at `now`, given whether a key is set and the Worker's own
/// backups, newest first.
pub fn check(has_key: bool, now: i64, own: &[Stored]) -> Check {
    if !has_key {
        Check::NoKey
    } else if backup::due(now, own.first().map(|b| b.taken_at)) {
        Check::Due
    } else {
        Check::NotDue
    }
}

/// The names to delete so that only the newest 7 of the Worker's own remain.
pub fn to_prune(own: &[Stored]) -> Vec<String> {
    let names: Vec<String> = own.iter().map(|b| b.name.clone()).collect();
    backup::to_remove(&names)
}

/// The backup key in the secret's text, if the secret is set. A secret that is not a key
/// is an error, so a mistyped key is not taken for none.
pub fn parse_key(secret: Option<&str>) -> Result<Option<BackupKey>, String> {
    match secret {
        None => Ok(None),
        Some(text) => BackupKey::parse(text).map(Some).ok_or_else(|| {
            format!("{BACKUP_KEY} is not a backup key: 64 hexadecimal digits, as `klenba-server admin backup-key` prints")
        }),
    }
}

// ---- In the Worker ---------------------------------------------------------------------

/// The backup key the deployment's secret holds, if it is set.
pub fn configured_key(env: &Env) -> ApiResult<Option<BackupKey>> {
    let secret = env.var(BACKUP_KEY).ok().map(|v| v.to_string());
    parse_key(secret.as_deref()).map_err(internal)
}

/// What a backup needs that the deployment has no backup key.
pub fn no_key() -> ApiError {
    ApiError::new(
        ErrorCode::NotFound,
        format!(
            "this server has no backup key: set its {BACKUP_KEY} secret to the key \
         `klenba-server admin backup-key` printed"
        ),
    )
}

/// The Worker's own backups of the Accounts object `accounts`, newest first.
pub async fn list(env: &Env, accounts: &str) -> ApiResult<Vec<Stored>> {
    let objects = Objects::new(env).map_err(internal)?;
    let files = objects.list(&prefix(accounts)).await.map_err(internal)?;
    Ok(own(&files))
}

/// How a backup is cut up: the most each namespace's page holds, and the size of the
/// upload's parts. The deployed Worker uses [`Sizes::DEFAULT`]; tests set smaller ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sizes {
    pub page: PageLimits,
    pub part: usize,
}

impl Sizes {
    pub const DEFAULT: Sizes = Sizes {
        page: PageLimits::DEFAULT,
        part: 8 * 1024 * 1024,
    };
    /// The smallest part R2 takes, but for the last.
    pub const MIN_PART: usize = 5 * 1024 * 1024;
}

/// What a version 3 backup's segments hold (`docs/format.md`, "Streamed backups").
#[derive(Debug, PartialEq, Eq)]
pub enum Contents<'a> {
    /// The first: the manifest's JSON.
    Manifest(&'a [u8]),
    /// A namespace's page, its JSON.
    Page(NamespaceId, &'a [u8]),
    /// The last: nothing.
    End,
}

const MANIFEST: u8 = b'M';
const PAGE: u8 = b'P';
const END: u8 = b'E';

impl Contents<'_> {
    pub fn to_bytes(&self) -> Vec<u8> {
        match self {
            Contents::Manifest(json) => [&[MANIFEST][..], json].concat(),
            Contents::Page(id, json) => [&[PAGE][..], id.as_bytes(), json].concat(),
            Contents::End => vec![END],
        }
    }

    /// A segment's contents, or none if they are not one of the three.
    pub fn parse(bytes: &[u8]) -> Option<Contents<'_>> {
        let (&kind, rest) = bytes.split_first()?;
        match kind {
            MANIFEST => Some(Contents::Manifest(rest)),
            PAGE if rest.len() >= NamespaceId::LEN => {
                let (id, json) = rest.split_at(NamespaceId::LEN);
                let id = NamespaceId::from_bytes(id.try_into().ok()?);
                Some(Contents::Page(id, json))
            }
            END if rest.is_empty() => Some(Contents::End),
            _ => None,
        }
    }
}

/// Takes a backup of the Accounts object `accounts`, and every namespace it names, as of
/// `now`: the accounts copied, then each namespace from the moment its copy begins, page
/// by page, each page sealed and stored as it comes (design D5). Then all but the newest
/// 7 are removed. Returns its name and size. A failure stores nothing and removes
/// nothing.
pub async fn take(
    env: &Env,
    accounts: &str,
    key: &BackupKey,
    now: i64,
    sizes: Sizes,
) -> ApiResult<(String, u64)> {
    let AccountsImport {
        secret,
        accounts: rows,
    } = AccountsStub::new(env, accounts)?.export().await?;
    let mut namespaces = Vec::new();
    for owner in &rows.owners {
        namespaces.push(
            NamespaceStub::new(env, owner.namespace)?
                .backup_start()
                .await?,
        );
    }
    let manifest = BackupManifest {
        version: EXPORT_VERSION,
        exported_at: now,
        secret,
        accounts: rows,
        namespaces,
    };
    let name = name::for_time(now);
    let objects = Objects::new(env).map_err(internal)?;
    let prefix = prefix(accounts);
    let mut upload = objects
        .start_upload(&object_key(&prefix, &name), sizes.part)
        .await
        .map_err(internal)?;
    if let Err(e) = write(env, &mut upload, key, &name, &manifest, sizes.page).await {
        if let Err(abort) = upload.abort().await {
            console_warn!("could not abort a failed backup's upload ({abort})");
        }
        return Err(e);
    }
    let size = upload.complete().await.map_err(internal)?;
    if let Err(e) = prune(&objects, &prefix).await {
        console_warn!("could not remove old backups ({e}); the next backup will try again");
    }
    Ok((name, size))
}

/// Writes the backup called `name` of what `manifest` names into `upload`.
async fn write(
    env: &Env,
    upload: &mut Upload,
    key: &BackupKey,
    name: &str,
    manifest: &BackupManifest,
    limits: PageLimits,
) -> ApiResult<()> {
    let (mut sealer, header) = Sealer::new(key, name, format::STREAM, manifest.exported_at);
    upload.write(&header).await.map_err(internal)?;
    let json = Zeroizing::new(serde_json::to_vec(manifest).map_err(internal)?);
    let mut seal = |contents: Contents<'_>| {
        sealer
            .segment(&Zeroizing::new(contents.to_bytes()))
            .map_err(internal)
    };
    let segment = seal(Contents::Manifest(&json))?;
    upload.write(&segment).await.map_err(internal)?;
    for ns in &manifest.namespaces {
        let stub = NamespaceStub::new(env, ns.id)?;
        let mut after = 0;
        while after < ns.seq {
            let (page, end) = stub.backup_page(after, ns.seq, limits).await?;
            if end <= after {
                return Err(internal(format!(
                    "namespace {}'s page after {after} did not move on",
                    ns.id
                )));
            }
            let segment = seal(Contents::Page(ns.id, page.as_bytes()))?;
            upload.write(&segment).await.map_err(internal)?;
            after = end;
        }
    }
    let end = sealer.finish(&Contents::End.to_bytes()).map_err(internal)?;
    upload.write(&end).await.map_err(internal)
}

async fn prune(objects: &Objects, prefix: &str) -> worker::Result<()> {
    for name in to_prune(&own(&objects.list(prefix).await?)) {
        objects.delete(&object_key(prefix, &name)).await?;
    }
    Ok(())
}

/// The hourly check for the Accounts object `accounts` at `now`: a backup if one is due.
/// Returns its name and size if it took one.
pub async fn hourly(
    env: &Env,
    accounts: &str,
    now: i64,
    sizes: Sizes,
) -> ApiResult<Option<(String, u64)>> {
    let key = configured_key(env)?;
    let own = list(env, accounts).await?;
    match (check(key.is_some(), now, &own), key) {
        (Check::Due, Some(key)) => take(env, accounts, &key, now, sizes).await.map(Some),
        _ => Ok(None),
    }
}

/// The backup called `name` among the Accounts object's, opened with `key`: refused,
/// changing nothing, when there is none, or it cannot be read with this key, or was
/// altered or renamed.
pub async fn open(env: &Env, accounts: &str, key: &BackupKey, name: &str) -> ApiResult<Export> {
    let missing = || ApiError::new(ErrorCode::NotFound, format!("there is no backup {name}"));
    if name::time_of(name).is_none() {
        return Err(missing());
    }
    let objects = Objects::new(env).map_err(internal)?;
    let Some(sealed) = objects
        .get(&object_key(&prefix(accounts), name))
        .await
        .map_err(internal)?
    else {
        return Err(missing());
    };
    let opened = format::open(key, name, format::WORKER, &sealed)
        .map_err(|e| ApiError::malformed(format!("backup {name} was refused: {e}")))?;
    let export: Export = serde_json::from_slice(&opened.contents).map_err(|e| {
        ApiError::malformed(format!("backup {name} does not hold a whole export: {e}"))
    })?;
    if export.version != EXPORT_VERSION {
        return Err(ApiError::malformed(format!(
            "backup {name} holds an export of version {}, and this Worker reads {EXPORT_VERSION}",
            export.version
        )));
    }
    Ok(export)
}

/// Asks the Accounts object, and each namespace in `export`, what importing it would do,
/// writing nothing: the first refusal, if any, or else whether every object already
/// holds exactly what `export` does.
async fn dry_run(env: &Env, accounts: &AccountsStub, export: &Export) -> ApiResult<bool> {
    let import = AccountsImport {
        secret: export.secret,
        accounts: export.accounts.clone(),
    };
    let mut all_there = accounts.import_accounts(import, true).await? == Imported::AlreadyThere;
    for ns in &export.namespaces {
        let done = NamespaceStub::new(env, ns.id)?.import(ns, true).await?;
        all_there &= done == Imported::AlreadyThere;
    }
    Ok(all_there)
}

/// Opens the backup called `name` and says what it holds, and whether this server would
/// take it, changing nothing.
pub async fn check_backup(
    env: &Env,
    accounts: &str,
    key: &BackupKey,
    name: &str,
) -> ApiResult<BackupCheck> {
    let export = open(env, accounts, key, name).await?;
    let stub = AccountsStub::new(env, accounts)?;
    let (refused, already_there) = match dry_run(env, &stub, &export).await {
        Ok(all_there) => (None, all_there),
        Err(e) if e.code == ErrorCode::Malformed => (Some(e.message), false),
        Err(e) => return Err(e),
    };
    Ok(BackupCheck {
        taken_at: export.exported_at,
        holds: export.expected_report(),
        refused,
        already_there,
    })
}

/// Restores the backup called `name` into this server, by the move's import: first every
/// object is asked, and any refusal refuses the restore before anything is written; then
/// the accounts, then each namespace. Answers the backup's report and the server's.
pub async fn restore(
    env: &Env,
    accounts: &str,
    key: &BackupKey,
    name: &str,
) -> ApiResult<Restored> {
    let export = open(env, accounts, key, name).await?;
    let stub = AccountsStub::new(env, accounts)?;
    dry_run(env, &stub, &export).await?;
    let import = AccountsImport {
        secret: export.secret,
        accounts: export.accounts.clone(),
    };
    stub.import_accounts(import, false).await?;
    for ns in &export.namespaces {
        NamespaceStub::new(env, ns.id)?.import(ns, false).await?;
    }
    Ok(Restored {
        taken_at: export.exported_at,
        backup: export.expected_report(),
        server: crate::front::import_report(env, &stub).await?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 24 * 60 * 60;
    /// 2026-10-01 03:00:00 UTC.
    const T: i64 = 1_790_823_600;

    fn worker(t: i64) -> (String, u64) {
        (
            format!("{}{}", name::for_time(t), name::WORKER_EXTENSION),
            100,
        )
    }

    #[test]
    fn only_the_workers_own_newest_first() {
        let files = vec![
            worker(T),
            ("20261003T030000Z.klenba-backup".to_owned(), 5),
            worker(T + 2 * DAY),
            ("notes.txt".to_owned(), 1),
            (
                "instance/20261005T030000Z.klenba-worker-backup".to_owned(),
                1,
            ),
            worker(T + DAY),
        ];
        let own = own(&files);
        let names: Vec<&str> = own.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(
            names,
            ["20261003T030000Z", "20261002T030000Z", "20261001T030000Z"]
        );
        assert_eq!((own[2].taken_at, own[2].size), (T, 100));
    }

    #[test]
    fn a_backup_a_day_and_none_without_a_key() {
        let one = own(&[worker(T)]);
        assert_eq!(check(true, T, &[]), Check::Due, "none yet");
        assert_eq!(check(true, T + 23 * 3600, &one), Check::NotDue);
        assert_eq!(check(true, T + DAY + 1, &one), Check::Due);
        assert_eq!(check(false, T, &[]), Check::NoKey);
        assert_eq!(check(false, T + 30 * DAY, &one), Check::NoKey);
    }

    #[test]
    fn seven_of_its_own_are_kept() {
        let mut files: Vec<(String, u64)> = (0..9).map(|d| worker(T + d * DAY)).collect();
        files.push(("20260901T030000Z.klenba-backup".to_owned(), 5));
        let pruned = to_prune(&own(&files));
        assert_eq!(pruned, ["20261002T030000Z", "20261001T030000Z"]);
        assert!(to_prune(&own(&files[..7])).is_empty());
    }

    #[test]
    fn segments_say_what_they_hold() {
        let id = NamespaceId::from_bytes([7; 16]);
        for contents in [
            Contents::Manifest(b"{\"version\":1}"),
            Contents::Manifest(b""),
            Contents::Page(id, b"{\"revisions\":[]}"),
            Contents::Page(id, b""),
            Contents::End,
        ] {
            assert_eq!(Contents::parse(&contents.to_bytes()), Some(contents));
        }
        assert_eq!(Contents::parse(b""), None, "nothing");
        assert_eq!(Contents::parse(b"X{}"), None, "another kind");
        assert_eq!(
            Contents::parse(b"Pshort"),
            None,
            "a page without a whole ID"
        );
        assert_eq!(
            Contents::parse(b"Emore"),
            None,
            "an end that holds something"
        );
    }

    #[test]
    fn prefixes_and_keys() {
        assert_eq!(prefix("accounts"), "backups/");
        assert_eq!(prefix("accounts/abc"), "backups/abc/");
        assert_eq!(
            object_key("backups/", "20261001T030000Z"),
            "backups/20261001T030000Z.klenba-worker-backup"
        );
    }

    #[test]
    fn the_secret_is_a_key_or_unset() {
        assert_eq!(parse_key(None), Ok(None));
        let key = BackupKey::random();
        assert_eq!(parse_key(Some(&key.to_hex())), Ok(Some(key)));
        assert!(
            parse_key(Some("not a key"))
                .unwrap_err()
                .contains(BACKUP_KEY)
        );
    }
}
