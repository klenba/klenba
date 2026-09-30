//! Runs every `klenba-server` command shown in `docs/server.md` (except the
//! long-running `serve`) against a scratch data directory, in order.

use std::process::Command;

const DOC: &str = include_str!("../../../docs/server.md");

/// Lines of ```sh blocks that invoke klenba-server.
fn documented_commands() -> Vec<Vec<String>> {
    let mut commands = Vec::new();
    let mut in_sh = false;
    for line in DOC.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_sh = trimmed == "```sh";
            continue;
        }
        if in_sh && let Some(rest) = trimmed.strip_prefix("klenba-server ") {
            let args: Vec<String> = rest.split_whitespace().map(String::from).collect();
            if !args.iter().any(|a| a == "serve") {
                commands.push(args);
            }
        }
    }
    commands
}

/// What the invitee's client does with the code the admin gave them.
async fn sign_up(data_dir: &std::path::Path, code: &str) {
    use klenba_core::keys::{Argon2Params, create_account};
    let data = klenba_server::datadir::open(data_dir, &klenba_server::config::ChunkStore::Disk)
        .await
        .unwrap();
    let now = klenba_server::clock::Clock::system().now();
    let invite = klenba_server::accounts::invite_info(&data.store, code, now)
        .await
        .unwrap();
    let keys = create_account(
        invite.user_id,
        invite.namespace_id,
        "pw",
        Argon2Params::MINIMUM,
    )
    .unwrap();
    let request = klenba_protocol::SignupRequest {
        invite_code: code.to_owned(),
        bundle: keys.bundle.encode(),
        password_auth_key: *keys.password_auth_key.as_bytes(),
        recovery_auth_key: *keys.recovery_auth_key.as_bytes(),
        device_name: "laptop".into(),
    };
    klenba_server::accounts::signup(&data.store, &request, now)
        .await
        .unwrap();
    data.store.close().await;
}

#[tokio::test]
async fn documented_commands_run_as_written() {
    let commands = documented_commands();
    assert!(commands.len() >= 7, "found only {commands:?}");
    assert_eq!(commands[0], ["init"], "the guide starts with init");
    let dir = tempfile::tempdir().unwrap();
    // `move-chunks` needs a bucket: one in this process, reached through the settings.
    let bucket = klenba_server::testing::TestBucket::start().await;
    let s3 = bucket.settings();
    let key = klenba_server::backup::BackupKey::random();
    // The name the guide's restore example stands for: the backup taken before it.
    let mut last_backup = None;
    for mut args in commands {
        let on_bucket = args.len() >= 2
            && args[0] == "admin"
            && ["move-chunks", "backup", "restore-backup"].contains(&args[1].as_str());
        if args.len() == 3 && args[1] == "restore-backup" {
            args[2] = last_backup
                .clone()
                .expect("a backup is taken before one is restored");
        }
        let mut command = Command::new(env!("CARGO_BIN_EXE_klenba-server"));
        command
            .args(&args)
            .env("KLENBA_DATA_DIR", dir.path())
            .env_remove("KLENBA_CONFIG");
        if on_bucket {
            command
                .env("KLENBA_CHUNK_STORE", "s3")
                .env("KLENBA_S3_ENDPOINT", s3.endpoint.as_str())
                .env("KLENBA_S3_BUCKET", &s3.bucket)
                .env("KLENBA_S3_ACCESS_KEY_ID", &s3.access_key_id)
                .env("KLENBA_S3_SECRET_ACCESS_KEY", &s3.secret_access_key);
        }
        if on_bucket && args[1] != "move-chunks" {
            command.env("KLENBA_BACKUP_KEY", key.to_hex());
        }
        // The bucket answers from this process: wait without blocking it.
        let output = tokio::task::spawn_blocking(move || command.output().unwrap())
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "`klenba-server {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
        if args.len() >= 2 && args[0] == "admin" && args[1] == "invite" {
            let stdout = String::from_utf8(output.stdout).unwrap();
            sign_up(dir.path(), stdout.lines().last().unwrap()).await;
        } else if args == ["admin", "backup"] {
            let stdout = String::from_utf8(output.stdout).unwrap();
            last_backup = Some(stdout.trim().to_owned());
        }
    }
}

#[test]
fn the_documented_config_file_is_valid() {
    let start = DOC.find("```toml\n").unwrap() + "```toml\n".len();
    let end = start + DOC[start..].find("```").unwrap();
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), &DOC[start..end]).unwrap();
    let config =
        klenba_server::config::Config::load(Some(file.path()), &Default::default()).unwrap();
    assert_eq!(config.listen.to_string(), "127.0.0.1:8080");
    assert_eq!(config.trusted_proxies.len(), 1);
}

#[test]
fn proxy_advice_matches_the_limits() {
    use klenba_protocol::limits::{MAX_JSON_BODY, WAIT_MAX_SECS};
    assert!(DOC.contains("client_max_body_size 17m;") && MAX_JSON_BODY <= 17 << 20);
    assert!(DOC.contains("proxy_read_timeout 120s;") && WAIT_MAX_SECS < 120);
}
