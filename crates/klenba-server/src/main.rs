use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use klenba_server::backup::{self, BackupKey};
use klenba_server::blob::S3BlobStore;
use klenba_server::clock::Clock;
use klenba_server::config::{ChunkStore, Config};
use klenba_server::datadir::{self, InitOutcome};
use klenba_server::http::AppState;
use klenba_server::move_chunks::move_chunks;
use klenba_server::{admin, health};

/// The klenba server.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Config file (TOML). `KLENBA_*` environment variables override it.
    #[arg(long, global = true, env = "KLENBA_CONFIG")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create the data directory, database and server secret. Safe to run again.
    Init,
    /// Serve the HTTP API.
    Serve,
    /// Manage users (works while the server is running), back up the database, or move
    /// the chunks to a bucket.
    #[command(subcommand)]
    Admin(Admin),
    /// Ask the running server whether it is healthy: exits 0 if it answers that it can
    /// reach its database, 1 otherwise. For a container's health check.
    Health,
}

#[derive(Subcommand)]
enum Admin {
    #[command(flatten)]
    Users(UserAdmin),
    /// Move every chunk from the data directory to the bucket in the S3 settings, then
    /// switch the server to it. Run it with the server stopped; the files stay.
    MoveChunks,
    /// Print a new backup key, to keep in a password manager and give the server in a
    /// file. Needs no settings.
    BackupKey,
    /// Back up the database to the bucket now, even while the server runs.
    Backup,
    /// List the backups in the bucket, or restore one by name into the data directory,
    /// with the server stopped. The files it replaces are moved aside, never deleted.
    RestoreBackup { name: Option<String> },
    /// Write everything the server holds, and its secret, to a file for `klenba admin
    /// import` on Cloudflare. Run it with the server stopped. The file is readable only
    /// by you: keep it private, and delete it after the import.
    Export { file: std::path::PathBuf },
    /// Delete a user and the data of everything they own, chunk bytes included. The user
    /// must be disabled first; deleting cannot be undone. Backups already taken keep the
    /// data until they are replaced.
    Delete { username: String },
}

/// The admin commands that work on users, in the database alone.
#[derive(Subcommand)]
enum UserAdmin {
    /// Create a one-time invite code for a new user (valid for 7 days).
    Invite { username: String },
    /// List users with their status, usage, quota and devices.
    Users,
    /// Block a user from signing in and from all requests.
    Disable { username: String },
    /// Lift a block.
    Enable { username: String },
    /// Set a user's storage quota: a size such as 10GiB or 500MB, or `unlimited`.
    Quota { username: String, size: String },
}

#[tokio::main]
async fn main() -> ExitCode {
    // Logs go to standard error, so what a command prints stays clean on standard output.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let cli = Cli::parse();
    if let Command::Admin(Admin::BackupKey) = cli.command {
        // Before any settings are read, so a new server can make its key first.
        print_backup_key();
        return ExitCode::SUCCESS;
    }
    let env: HashMap<String, String> = std::env::vars().collect();
    let config = match Config::load(cli.config.as_deref(), &env) {
        Ok(config) => config,
        Err(e) => {
            eprintln!("klenba-server: {e}");
            return ExitCode::FAILURE;
        }
    };
    match run(cli.command, config).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("klenba-server: {e}");
            ExitCode::FAILURE
        }
    }
}

fn print_backup_key() {
    println!("{}", BackupKey::random().to_hex());
    eprintln!(
        "That is a new backup key. Keep a copy somewhere other than this server and its \
         bucket, such as a password manager: without it, no backup can be restored. Give \
         it to the server in a file named by backup_key_file, or in KLENBA_BACKUP_KEY."
    );
}

/// Completes on Ctrl-C or SIGTERM, which `docker stop` sends: whichever comes first.
/// Listening for SIGTERM is set up here, so a failure is an error before serving.
fn stop_signal() -> std::io::Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate())?;
    Ok(async move {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    })
}

const NO_BACKUP_KEY: &str = "backups need a backup key: create one with `klenba-server admin \
     backup-key`, and give it to the server in a file named by backup_key_file, or in \
     KLENBA_BACKUP_KEY";

async fn run(command: Command, config: Config) -> Result<(), Box<dyn std::error::Error>> {
    match command {
        Command::Init => {
            let outcome = datadir::init(&config.data_dir).await?;
            let dir = config.data_dir.display();
            match outcome {
                InitOutcome::Created => println!("Initialized {dir}"),
                InitOutcome::AlreadyInitialized => {
                    println!("{dir} is already initialized; nothing changed")
                }
            }
        }
        Command::Serve => {
            let _lock = datadir::lock(&config.data_dir)?;
            let data = datadir::open(&config.data_dir, &config.chunk_store).await?;
            let state = AppState::new(data, Clock::system(), &config);
            let stop = stop_signal()?;
            let listener = tokio::net::TcpListener::bind(config.listen).await?;
            tracing::info!("listening on http://{}", listener.local_addr()?);
            klenba_server::serve(state, listener, stop).await?;
            tracing::info!("stopped");
        }
        Command::Admin(Admin::MoveChunks) => {
            let ChunkStore::S3(bucket) = &config.chunk_store else {
                return Err(
                    "set the S3 settings for the bucket first: chunk_store = \"s3\", \
                            s3_endpoint, s3_bucket, s3_access_key_id and the secret key"
                        .into(),
                );
            };
            let chunks = config.data_dir.join(datadir::CHUNKS_DIR);
            println!(
                "Moving the chunks in {} to the bucket {}...",
                chunks.display(),
                config.chunk_store.identity().trim_start_matches("s3:")
            );
            let moved = move_chunks(&config.data_dir, bucket, &mut |n| {
                println!("  {n} copied");
            })
            .await?;
            println!("Moved {moved} chunks. The server now keeps its chunks in the bucket.");
            println!(
                "The files in {} are no longer used: delete them once the server works.",
                chunks.display()
            );
        }
        Command::Admin(Admin::RestoreBackup { name }) => {
            let ChunkStore::S3(settings) = &config.chunk_store else {
                return Err(
                    "backups are in the chunk bucket: set the S3 settings for it, \
                            chunk_store = \"s3\" among them"
                        .into(),
                );
            };
            let bucket = S3BlobStore::new(settings)?;
            match name {
                None => print!("{}", backup::listing(&backup::list(&bucket).await?)),
                Some(name) => {
                    let Some(key) = &config.backup_key else {
                        return Err(NO_BACKUP_KEY.into());
                    };
                    let _lock = datadir::lock_to_restore(&config.data_dir)?;
                    let restored = backup::restore::restore(
                        &bucket,
                        key,
                        &config.data_dir,
                        &name,
                        Clock::system().now(),
                    )
                    .await?;
                    print!("{}", restored.report());
                }
            }
        }
        Command::Admin(Admin::Backup) => {
            let data = datadir::open(&config.data_dir, &config.chunk_store).await?;
            let secret = std::sync::Arc::new(data.secret);
            let Some(backups) = klenba_server::backups(&data.store, &data.blobs, &secret, &config)
            else {
                return Err(NO_BACKUP_KEY.into());
            };
            let name = backups.take(Clock::system().now()).await?;
            println!("{name}");
            data.store.close().await;
        }
        Command::Admin(Admin::Export { file }) => {
            let data = datadir::open(&config.data_dir, &config.chunk_store).await?;
            let export = admin::export(&data.store, &data.secret, Clock::system().now()).await?;
            admin::write_export(&file, &export)?;
            let ns = &export.namespaces;
            println!(
                "Exported {} users, {} devices and {} namespaces ({} entries, {} revisions, {} chunks) to {}.",
                export.accounts.users.len(),
                export.accounts.devices.len(),
                ns.len(),
                ns.iter().map(|n| n.entries.len()).sum::<usize>(),
                ns.iter().map(|n| n.revisions.len()).sum::<usize>(),
                ns.iter().map(|n| n.chunks.len()).sum::<usize>(),
                file.display()
            );
            println!("It holds the server secret: delete it once it is imported.");
            data.store.close().await;
        }
        Command::Admin(Admin::Delete { username }) => {
            let data = datadir::open(&config.data_dir, &config.chunk_store).await?;
            admin::delete_user(&data.store, &data.blobs, &username).await?;
            println!("Deleted {username} and their data.");
            data.store.close().await;
        }
        Command::Admin(Admin::BackupKey) => print_backup_key(),
        Command::Admin(Admin::Users(command)) => {
            let data = datadir::open(&config.data_dir, &config.chunk_store).await?;
            run_admin(command, &data.store).await?;
        }
        Command::Health => health::check(config.listen).await?,
    }
    Ok(())
}

async fn run_admin(
    command: UserAdmin,
    store: &klenba_server::store::SqliteStore,
) -> Result<(), String> {
    match command {
        UserAdmin::Invite { username } => {
            let (code, expires_at) = admin::invite(store, &username, Clock::system().now()).await?;
            println!(
                "Invite for {username} (valid until {}):",
                admin::format_time(expires_at)
            );
            println!("{code}");
        }
        UserAdmin::Users => {
            let users = admin::users(store).await?;
            if users.is_empty() {
                println!("No users yet. Create one with `klenba-server admin invite <username>`.");
            }
            for u in users {
                let status = if u.disabled { "disabled" } else { "active" };
                let quota = u
                    .quota_bytes
                    .map_or("unlimited".to_owned(), admin::format_size);
                println!(
                    "{:<24} {:<8} {} of {}, {} device{}",
                    u.username,
                    status,
                    admin::format_size(u.usage_bytes),
                    quota,
                    u.devices,
                    if u.devices == 1 { "" } else { "s" }
                );
            }
        }
        UserAdmin::Disable { username } => {
            admin::set_disabled(store, &username, true).await?;
            println!("Disabled {username}.");
        }
        UserAdmin::Enable { username } => {
            admin::set_disabled(store, &username, false).await?;
            println!("Enabled {username}.");
        }
        UserAdmin::Quota { username, size } => {
            let quota = admin::parse_size(&size)?;
            admin::set_quota(store, &username, quota).await?;
            match quota {
                Some(bytes) => {
                    println!("Quota for {username} set to {}.", admin::format_size(bytes))
                }
                None => println!("{username} now has no quota."),
            }
        }
    }
    Ok(())
}
