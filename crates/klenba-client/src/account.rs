//! The account commands: everything `klenba signup`, `login`, `recover`, `logout`,
//! `password`, `recovery-key`, `devices` and `status` do, talking to the person only
//! through [`Prompt`] and keeping secrets only through [`KeyStore`].

use std::sync::Arc;

use klenba_core::NamespaceId;
use klenba_core::keys::{
    Argon2Params, KeyBundle, MasterKey, PasswordKeys, RecoveryKey, create_account,
};
use klenba_protocol::*;
use zeroize::Zeroizing;

use crate::api::{ApiError, Client};
use crate::config::{self, AccountConfig, KeyStorage, Paths};
use crate::error::{Error, ErrorKind, Result};
use crate::keystore::{DeviceSecrets, KEY_FILE_WARNING, KeyStore};
use crate::password;
use crate::prompt::Prompt;
use crate::time::format_time;

/// Bytes in binary units, e.g. `1.5 GiB`.
pub use klenba_core::size::format_size;

/// Where this device keeps its secrets, as chosen for `signup`, `login` or `recover`.
#[derive(Clone)]
pub struct Storage {
    pub store: Arc<dyn KeyStore>,
    pub kind: KeyStorage,
}

pub(crate) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| Error::other(format!("internal error: {e}")))?
}

fn host_of(server: &str) -> String {
    url::Url::parse(server)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| server.to_owned())
}

/// Maps a 401 to what this command means by it.
fn auth_error(message: &'static str) -> impl FnOnce(ApiError) -> Error {
    move |e| match e.status() {
        Some(401) => Error::new(ErrorKind::Auth, message),
        _ => Error::from(e),
    }
}

/// Before anything else: one account per computer user, HTTPS, a working key store.
async fn prepare(
    paths: &Paths,
    prompt: &mut dyn Prompt,
    storage: &Storage,
    server: &str,
) -> Result<Client> {
    config::require_none(paths)?;
    let client = Client::new(server)?;
    if storage.kind == KeyStorage::KeyFile {
        prompt.say(KEY_FILE_WARNING);
    }
    let store = storage.store.clone();
    blocking(move || store.probe()).await?;
    Ok(client)
}

/// Asks for a new password twice, until it is strong enough and both entries match.
fn new_password(
    prompt: &mut dyn Prompt,
    username: &str,
    server: &str,
) -> Result<Zeroizing<String>> {
    let host = host_of(server);
    loop {
        let first = prompt.secret("New password: ")?;
        if let Err(explanation) = password::check(&first, username, &host) {
            prompt.say(&explanation);
            continue;
        }
        let second = prompt.secret("Repeat the new password: ")?;
        if *first != *second {
            prompt.say("The passwords differ; try again.");
            continue;
        }
        return Ok(first);
    }
}

async fn derive(
    password: Zeroizing<String>,
    salt: [u8; 16],
    params: Argon2Params,
) -> Result<PasswordKeys> {
    blocking(move || PasswordKeys::derive(&password, &salt, params).map_err(Error::from)).await
}

/// Shows the 24 words once and asks for three of them back.
pub fn show_and_confirm_recovery_key(prompt: &mut dyn Prompt, key: &RecoveryKey) -> Result<()> {
    let phrase = key.phrase();
    let words: Vec<&str> = phrase.split(' ').collect();
    prompt.say(
        "Your recovery key is below. Write these 24 words down and keep them somewhere safe.\n\
         They are the only way into your account if you forget your password.\n\
         Nobody, including your server's admin, can recover your account for you.\n",
    );
    let mut grid = Zeroizing::new(String::new());
    for row in 0..6 {
        let line: Vec<String> = (0..4)
            .map(|col| {
                let n = col * 6 + row;
                format!("{:>2}. {:<10}", n + 1, words[n])
            })
            .collect();
        grid.push_str(line.join("  ").trim_end());
        grid.push('\n');
    }
    prompt.say(&grid);
    prompt.say("To make sure you have them, type the words asked for.");
    for position in three_positions() {
        let expected = words[position];
        loop {
            let answer = prompt.line(&format!("Word {}: ", position + 1))?;
            if word_matches(expected, &answer) {
                break;
            }
            prompt.say(&format!(
                "Word {} is not right; check it and try again.",
                position + 1
            ));
        }
    }
    if prompt.interactive() {
        let answer = prompt.line("Clear the screen so the words are not left on it? [Y/n] ")?;
        if !answer.trim().eq_ignore_ascii_case("n") {
            prompt.say("\x1b[2J\x1b[3J\x1b[H");
        }
    }
    Ok(())
}

/// Case-insensitive, and any prefix of at least 4 letters stands for the word.
fn word_matches(expected: &str, answer: &str) -> bool {
    let answer = answer.trim().to_lowercase();
    answer == expected || (answer.chars().count() >= 4 && expected.starts_with(&answer))
}

/// Three distinct random positions, in increasing order.
fn three_positions() -> Vec<usize> {
    let mut picked = Vec::new();
    while picked.len() < 3 {
        let mut byte = [0u8; 1];
        getrandom::fill(&mut byte).expect("operating system random number generator failed");
        let n = usize::from(byte[0]) % 24;
        if !picked.contains(&n) {
            picked.push(n);
        }
    }
    picked.sort();
    picked
}

/// The root namespace the server mounts for this account.
async fn root_namespace(client: &Client) -> Result<NamespaceId> {
    let account = client.account().await?;
    account
        .mounts
        .iter()
        .find(|m| m.path == "/")
        .map(|m| m.namespace_id)
        .ok_or_else(|| Error::other("the server lists no root folder for this account"))
}

/// Refuses a key bundle older than one this computer has unlocked: a server serving it
/// would undo a password or recovery-key change.
pub fn checked_generation(config: &AccountConfig, bundle: &KeyBundle) -> Result<()> {
    if bundle.generation < config.bundle_generation {
        return Err(Error::new(
            ErrorKind::Server,
            format!(
                "the server sent an older key bundle (generation {}) than this computer has \
                 unlocked ({}); refusing it, as it would undo a password or recovery-key change",
                bundle.generation, config.bundle_generation
            ),
        ));
    }
    Ok(())
}

/// Remembers a later bundle generation in the configuration.
pub fn remember_generation(paths: &Paths, config: &AccountConfig, generation: u64) -> Result<()> {
    if generation > config.bundle_generation {
        let mut later = config.clone();
        later.bundle_generation = generation;
        config::save(paths, &later)?;
    }
    Ok(())
}

/// Stores the device's secrets, then the configuration: the last step of signing in.
#[allow(clippy::too_many_arguments)]
async fn finish_sign_in(
    paths: &Paths,
    storage: &Storage,
    server: &Client,
    username: &str,
    device_name: &str,
    session: &DeviceSession,
    master: &MasterKey,
    namespace_id: NamespaceId,
    bundle_generation: u64,
) -> Result<AccountConfig> {
    let config = AccountConfig {
        server: server.base().to_owned(),
        username: username.to_owned(),
        user_id: master.user_id(),
        namespace_id,
        device_id: session.device_id,
        key_storage: storage.kind,
        folder: None,
        device_name: device_name.to_owned(),
        bundle_generation,
    };
    let secrets = DeviceSecrets::new(session.device_token.clone(), master);
    let (store, account) = (storage.store.clone(), config.keychain_account());
    blocking(move || store.save(&account, &secrets)).await?;
    config::save(paths, &config)?;
    Ok(config)
}

// ---- signup, login, recover ------------------------------------------------------------

pub async fn signup(
    paths: &Paths,
    prompt: &mut dyn Prompt,
    storage: &Storage,
    server: &str,
    invite_code: Option<&str>,
    device_name: &str,
) -> Result<AccountConfig> {
    let client = prepare(paths, prompt, storage, server).await?;
    // Asked for when not given, so it need not be on the command line, where other
    // users of the computer can see it.
    let asked;
    let invite_code = match invite_code {
        Some(code) => code,
        None => {
            asked = prompt.line("Invite code: ")?;
            asked.trim()
        }
    };
    let invite = client
        .invite(invite_code)
        .await
        .map_err(|e| match e.status() {
            Some(404) => {
                Error::usage("this invite code is not valid; it may have been used or have expired")
            }
            _ => Error::from(e),
        })?;
    prompt.say(&format!(
        "Creating account {} on {}.",
        invite.username,
        host_of(client.base())
    ));
    let password = new_password(prompt, &invite.username, client.base())?;
    prompt.say("Deriving your keys; this takes a moment...");
    let (user_id, namespace_id) = (invite.user_id, invite.namespace_id);
    let account = blocking(move || {
        create_account(user_id, namespace_id, &password, Argon2Params::DEFAULT).map_err(Error::from)
    })
    .await?;
    show_and_confirm_recovery_key(prompt, &account.recovery_key)?;

    // Only now, with the recovery key confirmed, does the account come into existence.
    let session = client
        .signup(&SignupRequest {
            invite_code: invite_code.to_owned(),
            bundle: account.bundle.encode(),
            password_auth_key: *account.password_auth_key.as_bytes(),
            recovery_auth_key: *account.recovery_auth_key.as_bytes(),
            device_name: device_name.to_owned(),
        })
        .await?;
    let master = account
        .bundle
        .unlock_with_recovery_key(&account.recovery_key)?;
    let config = finish_sign_in(
        paths,
        storage,
        &client,
        &invite.username,
        device_name,
        &session,
        &master,
        namespace_id,
        account.bundle.generation,
    )
    .await?;
    prompt.say(&format!(
        "Signed in as {} on this computer.",
        config.username
    ));
    Ok(config)
}

pub async fn login(
    paths: &Paths,
    prompt: &mut dyn Prompt,
    storage: &Storage,
    server: &str,
    username: &str,
    device_name: &str,
) -> Result<AccountConfig> {
    let client = prepare(paths, prompt, storage, server).await?;
    let password = prompt.secret("Password: ")?;
    let pre = client.prelogin(username).await?;
    let params = Argon2Params {
        memory_kib: pre.memory_kib,
        iterations: pre.iterations,
        parallelism: pre.parallelism,
    };
    let keys = derive(password, pre.salt, params).await?;
    let response = client
        .login(&LoginRequest {
            username: username.to_owned(),
            password_auth_key: *keys.auth_key().as_bytes(),
            device_name: device_name.to_owned(),
        })
        .await
        .map_err(auth_error("wrong username or password"))?;
    let bundle = KeyBundle::decode(&response.bundle).map_err(Error::from)?;
    let master = bundle
        .unlock_with_password(&keys)
        .map_err(|_| Error::new(ErrorKind::Auth, "wrong username or password"))?;
    let signed_in = client.with_token(&response.device_token);
    let namespace_id = root_namespace(&signed_in).await?;
    bundle.namespace_key(&master, namespace_id)?;
    let session = DeviceSession {
        device_id: response.device_id,
        device_token: response.device_token.clone(),
    };
    let config = finish_sign_in(
        paths,
        storage,
        &client,
        username,
        device_name,
        &session,
        &master,
        namespace_id,
        bundle.generation,
    )
    .await?;
    prompt.say(&format!("Signed in as {username} on this computer."));
    Ok(config)
}

pub async fn recover(
    paths: &Paths,
    prompt: &mut dyn Prompt,
    storage: &Storage,
    server: &str,
    username: &str,
    device_name: &str,
) -> Result<AccountConfig> {
    let client = prepare(paths, prompt, storage, server).await?;
    // Not shown as it is typed, so it is not left on the screen or in its scrollback.
    let words = prompt.secret("Recovery key (the 24 words): ")?;
    let recovery_key = RecoveryKey::parse(&words)?;
    let fetched = client
        .recovery_bundle(&RecoverBundleRequest {
            username: username.to_owned(),
            recovery_auth_key: *recovery_key.auth_key().as_bytes(),
        })
        .await
        .map_err(auth_error("wrong username or recovery key"))?;
    let bundle = KeyBundle::decode(&fetched.bundle).map_err(Error::from)?;
    prompt.say("Choose a new password.");
    let password = new_password(prompt, username, client.base())?;
    prompt.say("Deriving your keys; this takes a moment...");
    let recovery_auth_key = *recovery_key.auth_key().as_bytes();
    let (reset, auth, master) = blocking(move || {
        {
            let (reset, auth) =
                bundle.reset_password(&recovery_key, &password, Argon2Params::DEFAULT)?;
            let master = reset.unlock_with_recovery_key(&recovery_key)?;
            Ok::<_, klenba_core::Error>((reset, auth, master))
        }
        .map_err(Error::from)
    })
    .await?;
    let session = client
        .recover(&RecoverRequest {
            username: username.to_owned(),
            recovery_auth_key,
            new_bundle: reset.encode(),
            new_password_auth_key: *auth.as_bytes(),
            device_name: device_name.to_owned(),
        })
        .await
        .map_err(auth_error("wrong username or recovery key"))?;
    let namespace_id = root_namespace(&client.with_token(&session.device_token)).await?;
    let config = finish_sign_in(
        paths,
        storage,
        &client,
        username,
        device_name,
        &session,
        &master,
        namespace_id,
        reset.generation,
    )
    .await?;
    prompt.say(&format!(
        "Your password is changed and this computer is signed in as {username}.\n\
         Your other devices are still signed in; review them with `klenba devices`."
    ));
    Ok(config)
}

// ---- signed-in commands ----------------------------------------------------------------

/// A signed-in device: its configuration, a client carrying its token, and its secrets.
pub struct Session {
    pub config: AccountConfig,
    pub client: Client,
    pub secrets: DeviceSecrets,
}

pub async fn session(paths: &Paths, store: Arc<dyn KeyStore>) -> Result<Session> {
    let config = config::require(paths)?;
    let account = config.keychain_account();
    let secrets = blocking(move || store.load(&account)).await?.ok_or_else(|| {
        Error::new(
            ErrorKind::KeyStore,
            "this computer's keys for the account are missing; run `klenba logout --force` and sign in again",
        )
    })?;
    let client = Client::new(&config.server)?.with_token(&secrets.device_token);
    Ok(Session {
        config,
        client,
        secrets,
    })
}

pub async fn logout(
    paths: &Paths,
    prompt: &mut (dyn Prompt + Send),
    store: Arc<dyn KeyStore>,
    force: bool,
) -> Result<()> {
    logout_with(
        paths,
        prompt,
        store,
        force,
        &mut crate::daemon::service::System,
    )
    .await
}

/// `logout`, with the commands that stop the background service supplied (for tests).
pub async fn logout_with(
    paths: &Paths,
    prompt: &mut (dyn Prompt + Send),
    store: Arc<dyn KeyStore>,
    force: bool,
    runner: &mut dyn crate::daemon::service::Runner,
) -> Result<()> {
    let session = session(paths, store.clone()).await?;
    // Nothing a sync moved aside is lost: no sync runs meanwhile, and what one left
    // parked goes back before anything is removed. If any cannot, nothing changes.
    let _turn = crate::sync::lock::take_sync_lock(paths, &mut || {
        prompt.say("Waiting for the background sync to finish...");
    })
    .await?;
    let stuck = crate::sync::put_back_parked(paths, &session.config).await?;
    if !stuck.is_empty() {
        return Err(Error::new(
            ErrorKind::Folder,
            format!(
                "an earlier sync stopped while moving {}, and it cannot go back in place; move \
                 it back into the folder yourself, then log out again. Nothing was changed",
                stuck.join(", ")
            ),
        ));
    }
    let revoked = match session.client.revoke_device(session.config.device_id).await {
        Ok(()) => true,
        // Already revoked elsewhere: nothing left to do on the server.
        Err(e) if e.status() == Some(401) => true,
        Err(e) if force => {
            prompt.say(&format!(
                "Could not reach the server ({}); removing this computer's keys anyway.",
                Error::from(e)
            ));
            false
        }
        Err(e) => {
            return Err(Error::new(
                ErrorKind::Server,
                format!(
                    "{}; nothing was changed. `klenba logout --force` removes this computer's keys without telling the server",
                    Error::from(e)
                ),
            ));
        }
    };
    let account = session.config.keychain_account();
    // The daemon first, so it is not left running for an account that is gone.
    if crate::daemon::service::installed(paths).is_some() {
        prompt.say(&crate::daemon::service::stop(paths, runner)?);
    }
    blocking(move || store.delete(&account)).await?;
    crate::sync::forget(paths, &session.config)?;
    config::remove(paths)?;
    if revoked {
        prompt.say("Signed out. This computer's keys are removed.");
    } else {
        prompt.say(&format!(
            "This computer's keys are removed, but the server still accepts this device until you revoke it \
             from another device with `klenba devices revoke {}`.",
            &session.config.device_id.to_hex()[..8]
        ));
    }
    Ok(())
}

/// Checks a typed password against the stored bundle, locally, before asking the server.
async fn unlock_with_password(
    bundle: &KeyBundle,
    password: Zeroizing<String>,
) -> Result<(PasswordKeys, MasterKey)> {
    let (salt, params) = (bundle.password.salt, bundle.password.params);
    let keys = derive(password, salt, params).await?;
    let master = bundle
        .unlock_with_password(&keys)
        .map_err(|_| Error::new(ErrorKind::Auth, "wrong password"))?;
    Ok((keys, master))
}

fn bundle_conflict(e: ApiError) -> Error {
    match e.status() {
        Some(409) => Error::new(
            ErrorKind::Server,
            "the account was changed from another device; try again",
        ),
        Some(401) => Error::new(ErrorKind::Auth, "wrong password"),
        _ => Error::from(e),
    }
}

pub async fn change_password(
    paths: &Paths,
    prompt: &mut dyn Prompt,
    store: Arc<dyn KeyStore>,
) -> Result<()> {
    let session = session(paths, store).await?;
    let account = session.client.account().await?;
    let bundle = KeyBundle::decode(&account.bundle).map_err(Error::from)?;
    checked_generation(&session.config, &bundle)?;
    let current = prompt.secret("Current password: ")?;
    let (current_keys, master) = unlock_with_password(&bundle, current).await?;
    let new = new_password(prompt, &session.config.username, &session.config.server)?;
    prompt.say("Deriving your keys; this takes a moment...");
    let (new_bundle, new_auth) = blocking(move || {
        bundle
            .change_password(&master, &new, Argon2Params::DEFAULT)
            .map_err(Error::from)
    })
    .await?;
    let generation = new_bundle.generation;
    session
        .client
        .change_password(&PasswordChangeRequest {
            current_password_auth_key: *current_keys.auth_key().as_bytes(),
            bundle_rev: account.bundle_rev,
            new_bundle: new_bundle.encode(),
            new_password_auth_key: *new_auth.as_bytes(),
        })
        .await
        .map_err(bundle_conflict)?;
    remember_generation(paths, &session.config, generation)?;
    prompt.say("Password changed. Use the new password when signing in other computers.");
    Ok(())
}

pub async fn replace_recovery_key(
    paths: &Paths,
    prompt: &mut dyn Prompt,
    store: Arc<dyn KeyStore>,
) -> Result<()> {
    let session = session(paths, store).await?;
    let account = session.client.account().await?;
    let bundle = KeyBundle::decode(&account.bundle).map_err(Error::from)?;
    checked_generation(&session.config, &bundle)?;
    let current = prompt.secret("Password: ")?;
    let (current_keys, master) = unlock_with_password(&bundle, current).await?;
    let (new_bundle, recovery_key, recovery_auth) = bundle.regenerate_recovery_key(&master)?;
    show_and_confirm_recovery_key(prompt, &recovery_key)?;
    session
        .client
        .change_recovery_key(&RecoveryKeyChangeRequest {
            current_password_auth_key: *current_keys.auth_key().as_bytes(),
            bundle_rev: account.bundle_rev,
            new_bundle: new_bundle.encode(),
            new_recovery_auth_key: *recovery_auth.as_bytes(),
        })
        .await
        .map_err(bundle_conflict)?;
    remember_generation(paths, &session.config, new_bundle.generation)?;
    prompt.say("Recovery key replaced. The old one no longer works.");
    Ok(())
}

pub async fn list_devices(
    paths: &Paths,
    prompt: &mut dyn Prompt,
    store: Arc<dyn KeyStore>,
) -> Result<Vec<DeviceInfo>> {
    let session = session(paths, store).await?;
    let devices = session.client.devices().await?.devices;
    for d in &devices {
        prompt.say(&format!(
            "{} {:<24} {}  last seen {}{}",
            if d.current { "*" } else { " " },
            d.name,
            d.device_id,
            format_time(d.last_seen_at),
            if d.current { "  (this computer)" } else { "" }
        ));
    }
    Ok(devices)
}

pub async fn revoke_device(
    paths: &Paths,
    prompt: &mut dyn Prompt,
    store: Arc<dyn KeyStore>,
    prefix: &str,
) -> Result<()> {
    let prefix = prefix.trim().to_lowercase();
    let session = session(paths, store).await?;
    let devices = session.client.devices().await?.devices;
    let device = pick_device(&devices, &prefix)?;
    if device.current {
        return Err(Error::usage(
            "that is this computer; use `klenba logout` to sign it out",
        ));
    }
    session.client.revoke_device(device.device_id).await?;
    prompt.say(&format!("Revoked {} ({}).", device.name, device.device_id));
    Ok(())
}

/// The one device whose ID starts with `prefix` (at least 6 hex digits).
pub fn pick_device<'a>(devices: &'a [DeviceInfo], prefix: &str) -> Result<&'a DeviceInfo> {
    if prefix.len() < 6 || !prefix.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::usage(
            "give at least the first 6 hexadecimal digits of the device ID",
        ));
    }
    let matching: Vec<&DeviceInfo> = devices
        .iter()
        .filter(|d| d.device_id.to_hex().starts_with(prefix))
        .collect();
    match matching.as_slice() {
        [one] => Ok(one),
        [] => Err(Error::usage(format!("no device's ID starts with {prefix}"))),
        _ => Err(Error::usage(format!(
            "{prefix} matches several devices; give more digits"
        ))),
    }
}

/// Shows the account, this computer, the storage used and the background sync, with what
/// the background sync left out one line per reason, or with `every_skipped` one per item.
/// When the
/// server can't be reached, shows what this computer knows and says so; returns the
/// server's view of the account when there was one.
pub async fn status(
    paths: &Paths,
    prompt: &mut dyn Prompt,
    store: Arc<dyn KeyStore>,
    every_skipped: bool,
) -> Result<Option<AccountResponse>> {
    if config::load(paths)?.is_none() {
        return Err(Error::new(
            ErrorKind::NotSignedIn,
            "not signed in on this computer; run `klenba signup` or `klenba login`",
        ));
    }
    let session = session(paths, store).await?;
    let config = &session.config;
    let from_server = async {
        let account = session.client.account().await?;
        let devices = session.client.devices().await?.devices;
        Ok::<_, Error>((account, devices))
    };
    // The server's version is extra: any failure to get it is only `unknown`.
    let server_version = async { session.client.health().await.ok().and_then(|h| h.version) };
    let (from_server, server_version) = tokio::join!(from_server, server_version);
    let (name, storage, account) = match from_server {
        Ok((account, devices)) => {
            let name = devices
                .iter()
                .find(|d| d.current)
                .map_or_else(|| config.device_name.clone(), |d| d.name.clone());
            let quota = account
                .quota_bytes
                .map_or("unlimited".to_owned(), format_size);
            let storage = format!("{} of {quota}", format_size(account.usage_bytes));
            (name, storage, Some(account))
        }
        Err(e) if e.kind == ErrorKind::Unreachable => (
            config.device_name.clone(),
            format!("unknown; the server can't be reached right now ({e})"),
            None,
        ),
        Err(e) => return Err(e),
    };
    let background = crate::sync::status::describe(
        crate::sync::lock::daemon_running(paths),
        crate::sync::status::read(paths).as_ref(),
        env!("KLENBA_COMMIT"),
        every_skipped,
    );
    prompt.say(&format!(
        "Signed in as {} on {}\nThis computer: {name} ({})\nStorage: {storage}\n{}\n{}",
        config.username,
        config.server,
        config.device_id,
        versions(server_version.as_deref()),
        background.join("\n")
    ));
    Ok(account)
}

/// This klenba's commit and the server's, or `unknown` for a server that didn't say.
fn versions(server: Option<&str>) -> String {
    format!(
        "Versions: this klenba {}, server {}",
        env!("KLENBA_COMMIT"),
        server.unwrap_or("unknown")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_name_both_commits() {
        let ours = env!("KLENBA_COMMIT");
        assert_eq!(
            versions(Some("1a2b3c4")),
            format!("Versions: this klenba {ours}, server 1a2b3c4")
        );
        assert_eq!(
            versions(None),
            format!("Versions: this klenba {ours}, server unknown")
        );
    }

    #[test]
    fn words_match_leniently() {
        assert!(word_matches("abandon", "abandon"));
        assert!(word_matches("abandon", " ABAND "));
        assert!(word_matches("abandon", "aban"));
        assert!(!word_matches("abandon", "aba"));
        assert!(!word_matches("abandon", "ability"));
        assert!(!word_matches("act", "action"));
    }

    #[test]
    fn three_distinct_positions() {
        for _ in 0..100 {
            let p = three_positions();
            assert_eq!(p.len(), 3);
            assert!(p[0] < p[1] && p[1] < p[2] && p[2] < 24);
        }
    }

    #[test]
    fn picking_a_device_by_prefix() {
        let device = |hex: &str| DeviceInfo {
            device_id: DeviceId::from_hex(hex).unwrap(),
            name: "d".into(),
            created_at: 0,
            last_seen_at: 0,
            current: false,
        };
        let devices = vec![
            device("abcdef0011223344556677889900aabb"),
            device("abcdef9911223344556677889900aabb"),
            device("12345600000000000000000000000000"),
        ];
        assert_eq!(
            pick_device(&devices, "123456").unwrap().device_id,
            devices[2].device_id
        );
        assert_eq!(
            pick_device(&devices, "abcdef00").unwrap().device_id,
            devices[0].device_id
        );
        assert!(
            pick_device(&devices, "abcdef")
                .unwrap_err()
                .to_string()
                .contains("several")
        );
        assert!(
            pick_device(&devices, "12345")
                .unwrap_err()
                .to_string()
                .contains("at least the first 6")
        );
        assert!(pick_device(&devices, "zzzzzz").is_err());
        assert!(
            pick_device(&devices, "ffffff")
                .unwrap_err()
                .to_string()
                .contains("no device")
        );
    }

    #[test]
    fn formats() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536 << 20), "1.5 GiB");
    }
}
