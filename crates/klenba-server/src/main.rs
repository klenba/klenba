use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use klenba_server::admin;
use klenba_server::clock::Clock;
use klenba_server::config::{ChunkStore, Config};
use klenba_server::datadir::{self, InitOutcome};
use klenba_server::http::AppState;
use klenba_server::move_chunks::move_chunks;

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
    /// Manage users (works while the server is running), or move the chunks to a bucket.
    #[command(subcommand)]
    Admin(Admin),
}

#[derive(Subcommand)]
enum Admin {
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
    /// Move every chunk from the data directory to the bucket in the S3 settings, then
    /// switch the server to it. Run it with the server stopped; the files stay.
    MoveChunks,
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let cli = Cli::parse();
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
            let listener = tokio::net::TcpListener::bind(config.listen).await?;
            tracing::info!("listening on http://{}", listener.local_addr()?);
            klenba_server::serve(state, listener, async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await?;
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
        Command::Admin(command) => {
            let data = datadir::open(&config.data_dir, &config.chunk_store).await?;
            run_admin(command, &data.store).await?;
        }
    }
    Ok(())
}

async fn run_admin(
    command: Admin,
    store: &klenba_server::store::SqliteStore,
) -> Result<(), String> {
    match command {
        Admin::Invite { username } => {
            let (code, expires_at) = admin::invite(store, &username, Clock::system().now()).await?;
            println!(
                "Invite for {username} (valid until {}):",
                admin::format_time(expires_at)
            );
            println!("{code}");
        }
        Admin::Users => {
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
        Admin::Disable { username } => {
            admin::set_disabled(store, &username, true).await?;
            println!("Disabled {username}.");
        }
        Admin::Enable { username } => {
            admin::set_disabled(store, &username, false).await?;
            println!("Enabled {username}.");
        }
        Admin::Quota { username, size } => {
            let quota = admin::parse_size(&size)?;
            admin::set_quota(store, &username, quota).await?;
            match quota {
                Some(bytes) => {
                    println!("Quota for {username} set to {}.", admin::format_size(bytes))
                }
                None => println!("{username} now has no quota."),
            }
        }
        Admin::MoveChunks => unreachable!("handled before the data directory opens"),
    }
    Ok(())
}
