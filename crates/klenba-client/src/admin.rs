//! `klenba admin`: the server owner's commands, through the server's admin routes, for a
//! server with no machine beside it to run `klenba-server admin` on, such as the Worker on
//! Cloudflare. The same commands, arguments and output, and `import`, which moves a home
//! server's data in.
//!
//! They take the server's admin token, asked for on first use and kept in the keychain
//! under the server's address. A token the server refuses is forgotten.

use std::path::Path;
use std::sync::Arc;

use klenba_core::size::{format_size, parse_size};
use klenba_protocol::AdminBackup;
use klenba_protocol::AdminUser;
use klenba_protocol::export::{
    AccountsImport, EXPORT_VERSION, Export, ImportReport, Imported, NamespaceReport,
};

use crate::account::blocking;
use crate::api::{ApiError, ApiResult, Client};
use crate::config::{self, Paths};
use crate::error::{Error, ErrorKind, Result};
use crate::keystore::TokenStore;
use crate::prompt::Prompt;
use crate::time::format_time;

/// The server the commands go to: the one given, or the signed-in account's.
pub fn server(paths: &Paths, given: Option<String>) -> Result<String> {
    match given {
        Some(server) => Ok(server),
        None => config::load(paths)?.map(|c| c.server).ok_or_else(|| {
            Error::new(
                ErrorKind::NotSignedIn,
                "not signed in on this computer; name the server with --server",
            )
        }),
    }
}

/// One server's admin routes, signed in with its admin token.
pub struct Admin {
    server: String,
    client: Client,
    tokens: Arc<dyn TokenStore>,
}

impl Admin {
    /// The token comes from the keychain, or is asked for and kept there. Where it cannot
    /// be kept, it is asked for each time.
    pub async fn connect(
        server: &str,
        tokens: Arc<dyn TokenStore>,
        prompt: &mut dyn Prompt,
    ) -> Result<Admin> {
        Admin::connect_with(Client::new(server)?, tokens, prompt).await
    }

    /// As [`Admin::connect`], through `client`: for tests, whose server may want headers
    /// of its own on every request.
    pub async fn connect_with(
        client: Client,
        tokens: Arc<dyn TokenStore>,
        prompt: &mut dyn Prompt,
    ) -> Result<Admin> {
        let server = client.base().to_owned();
        let stored = {
            let (tokens, server) = (tokens.clone(), server.clone());
            blocking(move || tokens.load_token(&server)).await
        };
        let token = match stored {
            Ok(Some(token)) => token,
            _ => {
                let token = prompt.secret(&format!("Admin token for {server}: "))?;
                let token = zeroize::Zeroizing::new(token.trim().to_owned());
                if token.is_empty() {
                    return Err(Error::new(ErrorKind::Usage, "no admin token given"));
                }
                let kept = {
                    let (tokens, server, token) = (tokens.clone(), server.clone(), token.clone());
                    blocking(move || tokens.save_token(&server, &token)).await
                };
                if let Err(e) = kept {
                    prompt.say(&format!(
                        "The admin token could not be kept ({e}), so it will be asked for again."
                    ));
                }
                token
            }
        };
        Ok(Admin {
            client: client.with_token(token.as_str()),
            server,
            tokens,
        })
    }

    /// A call's answer, or what its refusal means here.
    async fn call<T>(&self, call: impl Future<Output = ApiResult<T>>) -> Result<T> {
        match call.await {
            Ok(answer) => Ok(answer),
            Err(e) => Err(self.refused(e).await),
        }
    }

    async fn refused(&self, e: ApiError) -> Error {
        match &e {
            ApiError::Status { status: 401, .. } => {
                let (tokens, server) = (self.tokens.clone(), self.server.clone());
                if let Err(e) = blocking(move || tokens.delete_token(&server)).await {
                    return e;
                }
                Error::new(
                    ErrorKind::Auth,
                    format!(
                        "{} refused the admin token, so it is forgotten; run the command again \
                         to enter it",
                        self.server
                    ),
                )
            }
            // No such route, rather than no such user.
            ApiError::Status {
                status: 404, body, ..
            } if body.as_ref().is_none_or(|b| b.message == "not found") => Error::new(
                ErrorKind::Server,
                format!(
                    "{} has no admin routes: on a home server, use `klenba-server admin`; on \
                     Cloudflare, set the Worker's KLENBA_ADMIN_TOKEN secret",
                    self.server
                ),
            ),
            _ => Error::from(e),
        }
    }

    /// A one-time invite code for a new user.
    pub async fn invite(&self, username: &str, prompt: &mut dyn Prompt) -> Result<()> {
        let invite = self.call(self.client.admin_invite(username)).await?;
        prompt.say(&format!(
            "Invite for {username} (valid until {}):",
            format_time(invite.expires_at)
        ));
        prompt.say(&invite.code);
        Ok(())
    }

    /// Every user, with their status, usage, quota and devices.
    pub async fn users(&self, prompt: &mut dyn Prompt) -> Result<()> {
        let users = self.call(self.client.admin_users()).await?;
        if users.is_empty() {
            prompt.say("No users yet. Create one with `klenba admin invite <username>`.");
        }
        for user in &users {
            prompt.say(&user_line(user));
        }
        Ok(())
    }

    pub async fn set_disabled(
        &self,
        username: &str,
        disabled: bool,
        prompt: &mut dyn Prompt,
    ) -> Result<()> {
        self.call(self.client.admin_set_disabled(username, disabled))
            .await?;
        let done = if disabled { "Disabled" } else { "Enabled" };
        prompt.say(&format!("{done} {username}."));
        Ok(())
    }

    /// Deletes a disabled user and everything they stored. It cannot be undone, and
    /// backups already taken keep the data until they are replaced.
    pub async fn delete_user(&self, username: &str, prompt: &mut dyn Prompt) -> Result<()> {
        self.call(self.client.admin_delete_user(username)).await?;
        prompt.say(&format!("Deleted {username} and their data."));
        Ok(())
    }

    /// Takes a backup at once, and prints its name, as `klenba-server admin backup` does.
    pub async fn backup(&self, prompt: &mut dyn Prompt) -> Result<()> {
        let name = self.call(self.client.admin_backup()).await?;
        prompt.say(&name);
        Ok(())
    }

    /// The server's backups, newest first, as `klenba-server admin restore-backup` lists
    /// them.
    pub async fn backups(&self, prompt: &mut dyn Prompt) -> Result<()> {
        let backups = self.call(self.client.admin_backups()).await?;
        if backups.is_empty() {
            prompt.say("No backups in the bucket yet.");
        }
        for backup in &backups {
            prompt.say(&backup_line(backup));
        }
        Ok(())
    }

    /// Opens the backup called `name` on the server, and says when it was taken, what it
    /// holds, and whether this server would take it. Changes nothing.
    pub async fn check_backup(&self, name: &str, prompt: &mut dyn Prompt) -> Result<()> {
        let name = backup_name(name);
        let check = self.call(self.client.admin_check_backup(name)).await?;
        let holds = &check.holds;
        prompt.say(&format!(
            "The backup {name}, taken {}, opens with this server's backup key. It holds {}, \
             {}, {} and {}.",
            format_time(check.taken_at),
            plural(holds.users, "user"),
            plural(holds.invites, "invite"),
            plural(holds.devices, "device"),
            plural(holds.namespaces.len() as u64, "namespace")
        ));
        for ns in &check.holds.namespaces {
            prompt.say(&format!("Namespace {}: {}.", ns.id, namespace_counts(ns)));
        }
        prompt.say(&match (check.refused, check.already_there) {
            (Some(why), _) => format!(
                "Restoring it here would be refused ({why}). Restore it into a freshly \
                 deployed Worker (docs/server.md)."
            ),
            (None, true) => "This server already holds exactly what the backup does: \
                             restoring it here would change nothing."
                .to_owned(),
            (None, false) => "This server is empty: the backup can be restored here.".to_owned(),
        });
        Ok(())
    }

    /// Restores the backup called `name` into the server, which must be empty: then
    /// compares, namespace by namespace, what the server holds with the backup, and fails
    /// if any of it differs.
    pub async fn restore_backup(&self, name: &str, prompt: &mut dyn Prompt) -> Result<()> {
        let name = backup_name(name);
        let restored = self.call(self.client.admin_restore_backup(name)).await?;
        let (lines, agrees) = compare(&restored.backup, &restored.server, "the backup");
        for line in &lines {
            prompt.say(line);
        }
        if !agrees {
            return Err(Error::other(format!(
                "{} does not hold what the backup {name} does (above)",
                self.server
            )));
        }
        let taken = format_time(restored.taken_at);
        prompt.say(&format!("Restored the backup {name}, taken {taken}."));
        prompt.say(&format!(
            "Every computer that synced since {taken} must sign out and in again (`klenba \
             logout`, then `klenba login`): until then it can miss changes."
        ));
        Ok(())
    }

    /// `size` as people write it: `10GiB`, `500MB`, or `unlimited`.
    pub async fn set_quota(
        &self,
        username: &str,
        size: &str,
        prompt: &mut dyn Prompt,
    ) -> Result<()> {
        let quota = parse_size(size).map_err(|e| Error::new(ErrorKind::Usage, e))?;
        self.call(self.client.admin_set_quota(username, quota))
            .await?;
        prompt.say(&match quota {
            Some(bytes) => format!("Quota for {username} set to {}.", format_size(bytes)),
            None => format!("{username} now has no quota."),
        });
        Ok(())
    }

    /// Loads a home server's export into an empty Worker: the accounts, then each
    /// namespace. Then compares what the Worker reports with the file, namespace by
    /// namespace, and fails if any of it differs. Safe to run again: what is already there
    /// is skipped.
    pub async fn import(&self, file: &Path, prompt: &mut dyn Prompt) -> Result<()> {
        let export = read_export(file)?;
        let expected = export.expected_report();
        prompt.say(&format!(
            "Importing {}, {}, {} and {} into {}.",
            plural(expected.users, "user"),
            plural(expected.invites, "invite"),
            plural(expected.devices, "device"),
            plural(expected.namespaces.len() as u64, "namespace"),
            self.server
        ));
        let accounts = AccountsImport {
            secret: export.secret,
            accounts: export.accounts.clone(),
        };
        let done = self.call(self.client.import_accounts(&accounts)).await?;
        prompt.say(&format!("Accounts: {}.", imported(done)));
        let total = export.namespaces.len();
        for (i, rows) in export.namespaces.iter().enumerate() {
            let done = self.call(self.client.import_namespace(rows)).await?;
            prompt.say(&format!(
                "Namespace {}/{total} ({}): {}.",
                i + 1,
                rows.id,
                imported(done)
            ));
        }

        let held = self.call(self.client.import_report()).await?;
        let (lines, agrees) = compare(&expected, &held, "the file");
        for line in &lines {
            prompt.say(line);
        }
        if !agrees {
            return Err(Error::other(format!(
                "{} does not hold what {} says (above)",
                self.server,
                file.display()
            )));
        }
        prompt.say(&format!(
            "Everything in the file is there. Delete {} now: it holds the server secret.",
            file.display()
        ));
        Ok(())
    }
}

/// A backup's name as given: with or without its extension.
fn backup_name(given: &str) -> &str {
    given
        .strip_suffix(klenba_core::backup::name::WORKER_EXTENSION)
        .unwrap_or(given)
}

/// As `klenba-server admin restore-backup` lists a backup.
fn backup_line(backup: &AdminBackup) -> String {
    format!(
        "{}  taken {}  {}",
        backup.name,
        format_time(backup.taken_at),
        format_size(backup.size)
    )
}

/// As `klenba-server admin users` prints a user.
fn user_line(user: &AdminUser) -> String {
    let status = if user.disabled { "disabled" } else { "active" };
    let quota = user.quota_bytes.map_or("unlimited".to_owned(), format_size);
    format!(
        "{:<24} {:<8} {} of {}, {}",
        user.username,
        status,
        format_size(user.usage_bytes),
        quota,
        plural(user.devices, "device")
    )
}

fn read_export(file: &Path) -> Result<Export> {
    let bytes = std::fs::read(file)
        .map_err(|e| Error::other(format!("cannot read {}: {e}", file.display())))?;
    #[derive(serde::Deserialize)]
    struct Version {
        version: u32,
    }
    let not_export = |e: serde_json::Error| {
        Error::new(
            ErrorKind::Usage,
            format!(
                "{} is not a `klenba-server admin export` file: {e}",
                file.display()
            ),
        )
    };
    let version = serde_json::from_slice::<Version>(&bytes)
        .map_err(not_export)?
        .version;
    if version != EXPORT_VERSION {
        return Err(Error::new(
            ErrorKind::Usage,
            format!(
                "{} is an export of version {version}, and this klenba reads version \
                 {EXPORT_VERSION}: use the same release of klenba and klenba-server",
                file.display()
            ),
        ));
    }
    serde_json::from_slice(&bytes).map_err(not_export)
}

fn imported(done: Imported) -> &'static str {
    match done {
        Imported::Imported => "imported",
        Imported::AlreadyThere => "already there",
    }
}

fn plural(n: u64, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

fn accounts_counts(report: &ImportReport) -> String {
    format!(
        "{}, {} and {}",
        plural(report.users, "user"),
        plural(report.invites, "invite"),
        plural(report.devices, "device")
    )
}

fn namespace_counts(ns: &NamespaceReport) -> String {
    format!(
        "sequence value {}, {}, {}, {} and {}",
        ns.seq,
        format_size(ns.usage_bytes),
        plural(ns.entries, "entry").replace("entrys", "entries"),
        plural(ns.revisions, "revision"),
        plural(ns.chunks, "chunk")
    )
}

/// What the server holds against what `source` (the file, or the backup) says: a line
/// for the accounts and one for each namespace, and whether all of it agrees.
fn compare(expected: &ImportReport, held: &ImportReport, source: &str) -> (Vec<String>, bool) {
    let mut lines = Vec::new();
    let mut agrees = true;
    let (in_source, on_server) = (accounts_counts(expected), accounts_counts(held));
    if in_source == on_server {
        lines.push(format!("Accounts: {in_source}, as in {source}."));
    } else {
        agrees = false;
        lines.push(format!(
            "Accounts: {source} has {in_source}, but the server holds {on_server}."
        ));
    }
    for wanted in &expected.namespaces {
        let id = wanted.id;
        match held.namespaces.iter().find(|ns| ns.id == id) {
            Some(ns) if ns == wanted => {
                lines.push(format!(
                    "Namespace {id}: {}, as in {source}.",
                    namespace_counts(ns)
                ));
            }
            Some(ns) => {
                agrees = false;
                lines.push(format!(
                    "Namespace {id}: {source} has {}, but the server holds {}.",
                    namespace_counts(wanted),
                    namespace_counts(ns)
                ));
            }
            None => {
                agrees = false;
                lines.push(format!("Namespace {id}: not on the server."));
            }
        }
    }
    for ns in &held.namespaces {
        if !expected.namespaces.iter().any(|wanted| wanted.id == ns.id) {
            agrees = false;
            lines.push(format!(
                "Namespace {}: on the server, but not in {source}.",
                ns.id
            ));
        }
    }
    (lines, agrees)
}

#[cfg(test)]
mod tests {
    use klenba_core::NamespaceId;

    use super::*;

    fn namespace(seq: u64) -> NamespaceReport {
        NamespaceReport {
            id: NamespaceId::from_bytes([seq as u8; 16]),
            seq,
            usage_bytes: 1536,
            entries: 1,
            revisions: 2,
            chunks: 3,
        }
    }

    fn report(namespaces: Vec<NamespaceReport>) -> ImportReport {
        ImportReport {
            users: 1,
            invites: 0,
            devices: 2,
            namespaces,
        }
    }

    #[test]
    fn a_report_that_agrees() {
        let file = report(vec![namespace(7)]);
        let (lines, agrees) = compare(&file, &file.clone(), "the file");
        assert!(agrees);
        assert_eq!(
            lines[0],
            "Accounts: 1 user, 0 invites and 2 devices, as in the file."
        );
        assert_eq!(
            lines[1],
            format!(
                "Namespace {}: sequence value 7, 1.5 KiB, 1 entry, 2 revisions and 3 chunks, \
                 as in the file.",
                namespace(7).id
            )
        );
    }

    #[test]
    fn every_difference_is_named() {
        let file = report(vec![namespace(7), namespace(8)]);
        let mut held = report(vec![namespace(7), namespace(9)]);
        held.namespaces[0].entries = 0;
        held.devices = 1;
        let (lines, agrees) = compare(&file, &held, "the file");
        assert!(!agrees);
        assert_eq!(
            lines[0],
            "Accounts: the file has 1 user, 0 invites and 2 devices, but the server holds 1 \
             user, 0 invites and 1 device."
        );
        assert!(lines[1].contains("1 entry, 2 revisions"), "{}", lines[1]);
        assert!(lines[1].contains("but the server holds sequence value 7, 1.5 KiB, 0 entries"));
        assert_eq!(
            lines[2],
            format!("Namespace {}: not on the server.", namespace(8).id)
        );
        assert_eq!(
            lines[3],
            format!(
                "Namespace {}: on the server, but not in the file.",
                namespace(9).id
            )
        );
    }

    #[test]
    fn an_export_of_another_version_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("export.json");
        std::fs::write(&file, r#"{"version": 2, "anything": "else"}"#).unwrap();
        let e = read_export(&file).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Usage);
        assert!(e.to_string().contains("version 2"), "{e}");
        std::fs::write(&file, "not json").unwrap();
        assert!(
            read_export(&file)
                .unwrap_err()
                .to_string()
                .contains("not a")
        );
    }

    #[test]
    fn users_print_as_on_the_home_server() {
        let user = AdminUser {
            username: "bob".into(),
            disabled: false,
            usage_bytes: 1536,
            quota_bytes: None,
            devices: 1,
        };
        assert_eq!(
            user_line(&user),
            "bob                      active   1.5 KiB of unlimited, 1 device"
        );
    }
}
