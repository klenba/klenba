use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use klenba_client::account::{self, Storage};
use klenba_client::config::{self, KeyStorage, Paths};
use klenba_client::keystore::{KeyFileStore, KeyStore, KeychainStore};
use klenba_client::prompt::TerminalPrompt;

/// klenba: end-to-end encrypted file sync.
#[derive(Parser)]
#[command(name = "klenba", version = klenba_client::VERSION)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Args)]
struct SignIn {
    /// Keep this computer's keys in a file readable only by you, for machines without a
    /// system keyring. Anyone who can read the file can decrypt your data.
    #[arg(long)]
    key_file: bool,
    /// What to call this computer in `klenba devices` (default: its hostname).
    #[arg(long)]
    device_name: Option<String>,
}

#[derive(Subcommand)]
enum Command {
    /// Create your account with the invite code your server's admin gave you.
    Signup {
        /// The server's address, such as https://files.example.org
        server: String,
        /// Asked for when not given, which keeps it out of the process list.
        invite_code: Option<String>,
        #[command(flatten)]
        sign_in: SignIn,
    },
    /// Sign this computer in to your account.
    Login {
        server: String,
        username: String,
        #[command(flatten)]
        sign_in: SignIn,
    },
    /// Forgot your password? Set a new one with your 24-word recovery key.
    Recover {
        server: String,
        username: String,
        #[command(flatten)]
        sign_in: SignIn,
    },
    /// Sign this computer out and remove its keys.
    Logout {
        /// Remove this computer's keys even if the server cannot be reached.
        #[arg(long)]
        force: bool,
    },
    /// Change your password.
    Password,
    /// Replace your recovery key with a new one.
    RecoveryKey,
    /// List the devices signed in to your account, or revoke one.
    Devices {
        #[command(subcommand)]
        action: Option<DevicesAction>,
    },
    /// Show which account this computer is signed in to, and your storage.
    Status {
        /// List every file and folder the background sync left out, not one line per
        /// reason.
        #[arg(long)]
        skipped: bool,
    },
    /// Show the synced folder, or choose it before the first sync (default ~/Klenba).
    Folder { path: Option<std::path::PathBuf> },
    /// Keep this computer in sync in the background, now and whenever you log in.
    Start,
    /// Stop syncing in the background, and remove what `klenba start` set up.
    Stop,
    /// Keep the synced folder and the server in agreement until stopped: what
    /// `klenba start` runs in the background.
    Daemon {
        /// Write the log to this file (kept small) instead of standard error.
        #[arg(long)]
        log_file: Option<std::path::PathBuf>,
    },
    /// Show a file's earlier versions, or what changed in a folder and when.
    History {
        /// A file or folder in your klenba folder (default: the whole folder).
        path: Option<std::path::PathBuf>,
        /// Show everything, not only the latest 20.
        #[arg(long)]
        all: bool,
    },
    /// Look through your folder's history in the terminal, and put things back: the
    /// screen for `klenba history` and `klenba restore`.
    Tui,
    /// Put a file or folder back as it was: an earlier version, a deleted file, or a
    /// folder at a point in time. Never deletes or moves anything; asks first.
    Restore {
        /// A file or folder in your klenba folder; it need not exist now.
        path: std::path::PathBuf,
        /// The version to put back, by its number in `klenba history`.
        #[arg(long, conflicts_with = "at")]
        version: Option<usize>,
        /// Put it back as it was just before this local time: YYYY-MM-DD HH:MM.
        #[arg(long)]
        at: Option<String>,
        /// Go ahead without asking.
        #[arg(long)]
        yes: bool,
    },
    /// Bring the synced folder and the server into agreement, once.
    Sync {
        /// Go ahead even if the sync deletes many files and folders.
        #[arg(long)]
        allow_deletes: bool,
        /// List every file and folder left out, not one line per reason.
        #[arg(long)]
        skipped: bool,
    },
    /// For the server's owner: manage users, or move a home server's data in, through the
    /// server's admin routes. Asks for its admin token once, and keeps it in the keychain.
    Admin {
        /// The server's address (default: the server this computer is signed in to).
        #[arg(long, global = true)]
        server: Option<String>,
        #[command(subcommand)]
        action: AdminAction,
    },
}

#[derive(Subcommand)]
enum AdminAction {
    /// Create a one-time invite code for a new user (valid for 7 days).
    Invite { username: String },
    /// List users with their status, usage, quota and devices.
    Users,
    /// Block a user from signing in and from all requests.
    Disable { username: String },
    /// Lift a block.
    Enable { username: String },
    /// Delete a disabled user, their devices and all they stored. This cannot be undone:
    /// run `klenba admin disable <username>` first.
    Delete { username: String },
    /// Set a user's storage quota: a size such as 10GiB or 500MB, or `unlimited`.
    Quota { username: String, size: String },
    /// Load a home server's `klenba-server admin export` file into an empty server on
    /// Cloudflare, then check that it holds everything in the file. Safe to run again.
    Import { file: std::path::PathBuf },
    /// Back the server up now, sealed with its backup key, beside its daily backups in the
    /// bucket. Prints the backup's name.
    Backup,
    /// List the server's backups, check one with --check, or restore one by name into a
    /// freshly deployed, empty server (see docs/server.md).
    RestoreBackup {
        name: Option<String>,
        /// Open the backup on the server and say what it holds, changing nothing.
        #[arg(long, requires = "name")]
        check: bool,
    },
}

#[derive(Subcommand)]
enum DevicesAction {
    /// Sign a device out, by the first 6 or more digits of its ID.
    Revoke { id: String },
}

/// This computer's hostname, for naming the device.
fn hostname() -> String {
    std::process::Command::new("hostname")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|h| h.trim().to_owned())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "this computer".to_owned())
}

/// Where a new sign-in keeps its keys: the keychain, or the file when asked for.
fn chosen_storage(paths: &Paths, sign_in: &SignIn) -> Storage {
    if sign_in.key_file {
        Storage {
            store: Arc::new(KeyFileStore::new(paths.key_file())),
            kind: KeyStorage::KeyFile,
        }
    } else {
        Storage {
            store: Arc::new(KeychainStore),
            kind: KeyStorage::Keychain,
        }
    }
}

/// Where the signed-in account keeps its keys, as recorded at sign-in.
fn configured_store(paths: &Paths) -> klenba_client::Result<Arc<dyn KeyStore>> {
    Ok(match config::load(paths)?.map(|c| c.key_storage) {
        Some(KeyStorage::KeyFile) => Arc::new(KeyFileStore::new(paths.key_file())),
        _ => Arc::new(KeychainStore),
    })
}

async fn run(command: Command) -> klenba_client::Result<()> {
    let paths = Paths::from_env()?;
    let mut prompt = TerminalPrompt::new();
    let device = |sign_in: &SignIn| sign_in.device_name.clone().unwrap_or_else(hostname);
    match command {
        Command::Signup {
            server,
            invite_code,
            sign_in,
        } => {
            let storage = chosen_storage(&paths, &sign_in);
            account::signup(
                &paths,
                &mut prompt,
                &storage,
                &server,
                invite_code.as_deref(),
                &device(&sign_in),
            )
            .await?;
        }
        Command::Login {
            server,
            username,
            sign_in,
        } => {
            let storage = chosen_storage(&paths, &sign_in);
            account::login(
                &paths,
                &mut prompt,
                &storage,
                &server,
                &username,
                &device(&sign_in),
            )
            .await?;
        }
        Command::Recover {
            server,
            username,
            sign_in,
        } => {
            let storage = chosen_storage(&paths, &sign_in);
            account::recover(
                &paths,
                &mut prompt,
                &storage,
                &server,
                &username,
                &device(&sign_in),
            )
            .await?;
        }
        Command::Logout { force } => {
            account::logout(&paths, &mut prompt, configured_store(&paths)?, force).await?;
        }
        Command::Password => {
            account::change_password(&paths, &mut prompt, configured_store(&paths)?).await?
        }
        Command::RecoveryKey => {
            account::replace_recovery_key(&paths, &mut prompt, configured_store(&paths)?).await?;
        }
        Command::Devices { action: None } => {
            account::list_devices(&paths, &mut prompt, configured_store(&paths)?).await?;
        }
        Command::Devices {
            action: Some(DevicesAction::Revoke { id }),
        } => account::revoke_device(&paths, &mut prompt, configured_store(&paths)?, &id).await?,
        Command::Status { skipped } => {
            account::status(&paths, &mut prompt, configured_store(&paths)?, skipped).await?;
        }
        Command::Folder { path: None } => {
            let config = config::require(&paths)?;
            println!(
                "{}",
                klenba_client::sync::folder::folder_of(&config)?.display()
            );
        }
        Command::Folder { path: Some(path) } => {
            let chosen = klenba_client::sync::folder::set_folder(&paths, &path).await?;
            println!("This computer will sync {}.", chosen.display());
        }
        Command::Start => {
            use klenba_client::daemon::service::{self, Setup, System};
            println!("{}", service::start(&paths, &Setup::here()?, &mut System)?);
        }
        Command::Stop => {
            use klenba_client::daemon::service::{self, System};
            println!("{}", service::stop(&paths, &mut System)?);
        }
        Command::Daemon { log_file } => {
            use klenba_client::daemon::{self, DaemonOptions, log::Log};
            let options = DaemonOptions {
                log: log_file.map_or(Log::Stderr, Log::file),
                ..Default::default()
            };
            // Set up before the daemon starts, so a failure is an error, not a panic that
            // the service manager would restart over and over.
            let mut term =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).map_err(
                    |e| klenba_client::Error::other(format!("cannot listen for SIGTERM: {e}")),
                )?;
            let shutdown = async move {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            };
            // Signed out ends with success too: the status says why, and the service does
            // not restart it.
            let exit = daemon::run(&paths, configured_store(&paths)?, options, shutdown).await?;
            if let daemon::Exit::Updated { program } = exit {
                // The new version in this process's place, with the same arguments and
                // environment. If that fails, so does this command, and the service
                // starts its program again (`Restart=on-failure`).
                use std::os::unix::process::CommandExt;
                let error = std::process::Command::new(&program)
                    .args(std::env::args_os().skip(1))
                    .exec();
                return Err(klenba_client::Error::other(format!(
                    "cannot run the updated klenba at {}: {error}",
                    program.display()
                )));
            }
        }
        Command::History { path, all } => {
            let cwd = std::env::current_dir().map_err(|e| {
                klenba_client::Error::other(format!("cannot read the current directory: {e}"))
            })?;
            let lines = klenba_client::history::run::show(
                &paths,
                configured_store(&paths)?,
                path.as_deref(),
                &cwd,
                all,
                &mut prompt,
            )
            .await?;
            for line in lines {
                println!("{line}");
            }
        }
        Command::Tui => {
            klenba_client::tui::run(&paths, configured_store(&paths)?).await?;
        }
        Command::Restore {
            path,
            version,
            at,
            yes,
        } => {
            use klenba_client::history::plan::Target;
            let config = config::require(&paths)?;
            let folder = klenba_client::sync::folder::folder_of(&config)?;
            let cwd = std::env::current_dir().map_err(|e| {
                klenba_client::Error::other(format!("cannot read the current directory: {e}"))
            })?;
            let below = klenba_client::history::show::below_folder(&folder, &cwd, &path)?;
            let target = match (version, at) {
                (Some(n), _) => Target::Version(n),
                (None, Some(at)) => Target::Before(klenba_client::time::parse_time(&at)?),
                (None, None) => Target::Last,
            };
            let done = klenba_client::history::run::restore(
                &paths,
                configured_store(&paths)?,
                &below,
                target,
                yes,
                &mut prompt,
            )
            .await?;
            for refused in &done.refused {
                println!("{refused}");
            }
            if !done.refused.is_empty() {
                return Err(klenba_client::Error::other(
                    "some paths were not restored (listed above)",
                ));
            }
            if done.done > 0 {
                println!("Restored.");
            }
        }
        Command::Sync {
            allow_deletes,
            skipped,
        } => {
            let options = klenba_client::sync::run::Options {
                allow_deletes,
                ..Default::default()
            };
            let report = klenba_client::sync::run::sync(
                &paths,
                configured_store(&paths)?,
                &options,
                &mut prompt,
            )
            .await?;
            for line in report.lines(skipped) {
                println!("{line}");
            }
            if report.failed() {
                return Err(klenba_client::Error::other(
                    "some files and folders were not synced (listed above)",
                ));
            }
        }
        Command::Admin { server, action } => {
            use klenba_client::admin::{self, Admin};
            let server = admin::server(&paths, server)?;
            let admin = Admin::connect(&server, Arc::new(KeychainStore), &mut prompt).await?;
            match action {
                AdminAction::Invite { username } => admin.invite(&username, &mut prompt).await?,
                AdminAction::Users => admin.users(&mut prompt).await?,
                AdminAction::Disable { username } => {
                    admin.set_disabled(&username, true, &mut prompt).await?
                }
                AdminAction::Enable { username } => {
                    admin.set_disabled(&username, false, &mut prompt).await?
                }
                AdminAction::Delete { username } => {
                    admin.delete_user(&username, &mut prompt).await?
                }
                AdminAction::Quota { username, size } => {
                    admin.set_quota(&username, &size, &mut prompt).await?
                }
                AdminAction::Import { file } => admin.import(&file, &mut prompt).await?,
                AdminAction::Backup => admin.backup(&mut prompt).await?,
                AdminAction::RestoreBackup { name: None, .. } => admin.backups(&mut prompt).await?,
                AdminAction::RestoreBackup {
                    name: Some(name),
                    check: true,
                } => admin.check_backup(&name, &mut prompt).await?,
                AdminAction::RestoreBackup {
                    name: Some(name),
                    check: false,
                } => admin.restore_backup(&name, &mut prompt).await?,
            }
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli.command).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("klenba: {e}");
            ExitCode::from(e.kind.exit_code())
        }
    }
}

#[cfg(test)]
mod tests {
    use klenba_core::types::{ChunkRef, Entry, EntryKind, KeyBundle, Revision};
    use klenba_core::{ChunkId, EntryId, NameTag, NamespaceId};

    #[test]
    fn shared_types_are_available() {
        let entry = Entry {
            namespace_id: NamespaceId::random(),
            entry_id: EntryId::random(),
            parent_id: EntryId::ROOT,
            kind: EntryKind::File,
            name_tag: NameTag::from_bytes([0; 32]),
            current: Revision {
                rev: 1,
                kind: EntryKind::File,
                encrypted_metadata: Vec::new(),
                chunks: vec![ChunkRef {
                    id: ChunkId::from_bytes([1; 32]),
                    encrypted_len: 58,
                }],
            },
            deleted: false,
        };
        assert_eq!(entry.current.chunks.len(), 1);
        assert!(KeyBundle::decode(&[]).is_err());
    }
}
