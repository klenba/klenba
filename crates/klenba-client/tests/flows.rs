//! The account commands against a real server, with a scripted person at the prompts
//! and an in-memory key store (the `client-account` and `client-key-storage` specs).

use std::sync::Arc;

use klenba_client::ErrorKind;
use klenba_client::account::{self, Storage};
use klenba_client::api::Client;
use klenba_client::config::{self, KeyStorage, Paths};
use klenba_client::keystore::{KeyFileStore, KeyStore, MemoryKeyStore};
use klenba_client::prompt::ScriptedPrompt;
use klenba_server::testing::TestServer;

const STRONG: &str = "plinth marmot cider oboe";
const STRONGER: &str = "gravel tulip ferment quasar";

/// One computer: its own config directory and key store.
struct Computer {
    paths: Paths,
    store: MemoryKeyStore,
    _dir: tempfile::TempDir,
}

impl Computer {
    fn new() -> Computer {
        let dir = tempfile::tempdir().unwrap();
        Computer {
            paths: Paths {
                config_dir: dir.path().to_path_buf(),
                data_dir: dir.path().to_path_buf(),
            },
            store: MemoryKeyStore::default(),
            _dir: dir,
        }
    }

    fn storage(&self) -> Storage {
        Storage {
            store: Arc::new(self.store.clone()),
            kind: KeyStorage::Keychain,
        }
    }

    fn store(&self) -> Arc<dyn KeyStore> {
        Arc::new(self.store.clone())
    }
}

/// The recovery words from the most recent grid shown.
fn shown_words(said: &[String]) -> Vec<String> {
    let mut words = vec![String::new(); 24];
    for line in said.iter().flat_map(|text| text.lines()) {
        for cell in line.split("  ").map(str::trim).filter(|c| !c.is_empty()) {
            if let Some((n, word)) = cell.split_once(". ")
                && let Ok(n) = n.trim().parse::<usize>()
                && (1..=24).contains(&n)
            {
                words[n - 1] = word.trim().to_owned();
            }
        }
    }
    words
}

fn word_asked(label: &str) -> Option<usize> {
    label
        .strip_prefix("Word ")?
        .trim_end_matches(": ")
        .parse()
        .ok()
}

/// A person who types `password` for every password prompt and answers the word checks.
/// Gives up after 50 answers, so a test can never loop forever.
fn person(password: &'static str) -> impl FnMut(&str, &[String]) -> Option<String> {
    let mut answers = 0;
    move |label, said| {
        answers += 1;
        if answers > 50 {
            return None;
        }
        if let Some(n) = word_asked(label) {
            return Some(shown_words(said)[n - 1].clone());
        }
        Some(password.to_owned())
    }
}

async fn sign_up(
    server: &TestServer,
    computer: &Computer,
    username: &str,
) -> (String, Vec<String>) {
    let code = server.invite(username).await;
    let mut prompt = ScriptedPrompt::new(person(STRONG));
    account::signup(
        &computer.paths,
        &mut prompt,
        &computer.storage(),
        &server.url,
        Some(&code),
        "laptop",
    )
    .await
    .unwrap();
    (code, shown_words(&prompt.said))
}

async fn log_in(
    server: &TestServer,
    computer: &Computer,
    username: &str,
    password: &'static str,
) -> klenba_client::Result<()> {
    let mut prompt = ScriptedPrompt::new(person(password));
    account::login(
        &computer.paths,
        &mut prompt,
        &computer.storage(),
        &server.url,
        username,
        "desktop",
    )
    .await
    .map(|_| ())
}

async fn device_count(server: &TestServer) -> u64 {
    klenba_server::admin::users(&server.state.store)
        .await
        .unwrap()
        .iter()
        .map(|u| u.devices)
        .sum()
}

// ---- 4.1 signup -----------------------------------------------------------------------------

#[tokio::test]
async fn signup_confirms_the_recovery_key_then_signs_in() {
    let server = TestServer::start().await;
    let laptop = Computer::new();
    let code = server.invite("bob").await;
    let mut prompt = ScriptedPrompt::new(person(STRONG));
    let config = account::signup(
        &laptop.paths,
        &mut prompt,
        &laptop.storage(),
        &server.url,
        Some(&code),
        "laptop",
    )
    .await
    .unwrap();
    assert_eq!(config.username, "bob");
    let transcript = prompt.transcript();
    assert!(transcript.contains("Nobody, including your server's admin, can recover your account"));
    assert_eq!(
        shown_words(&prompt.said)
            .iter()
            .filter(|w| !w.is_empty())
            .count(),
        24
    );
    assert_eq!(
        prompt
            .asked
            .iter()
            .filter(|l| l.starts_with("Word "))
            .count(),
        3
    );
    assert!(transcript.ends_with("Signed in as bob on this computer."));

    // Status works from the stored keys, with nothing more typed.
    let mut quiet = ScriptedPrompt::new(|_, _| None);
    let account = account::status(&laptop.paths, &mut quiet, laptop.store(), false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(account.username, "bob");
    assert!(quiet.transcript().contains("Signed in as bob on"));

    // The config holds no secrets.
    let text = std::fs::read_to_string(laptop.paths.config_file()).unwrap();
    for field in ["token", "password", "master"] {
        assert!(!text.contains(field), "{field} in {text}");
    }
    // One account per computer user.
    let err = account::signup(
        &laptop.paths,
        &mut ScriptedPrompt::new(person(STRONG)),
        &laptop.storage(),
        &server.url,
        Some(&code),
        "x",
    )
    .await
    .unwrap_err();
    assert_eq!(err.kind, ErrorKind::AlreadySignedIn);
}

/// Without an invite code on the command line, where other users of the computer could
/// see it, signup asks for one.
#[tokio::test]
async fn signup_asks_for_the_invite_code_when_not_given() {
    let server = TestServer::start().await;
    let computer = Computer::new();
    let code = server.invite("bob").await;
    let mut password = person(STRONG);
    let mut prompt = ScriptedPrompt::new(move |label, said| {
        if label == "Invite code: " {
            Some(format!("  {code}\n"))
        } else {
            password(label, said)
        }
    });
    account::signup(
        &computer.paths,
        &mut prompt,
        &computer.storage(),
        &server.url,
        None,
        "laptop",
    )
    .await
    .unwrap();
    assert_eq!(prompt.asked[0], "Invite code: ");
}

#[tokio::test]
async fn weak_or_mismatched_passwords_are_asked_again() {
    let server = TestServer::start().await;
    let laptop = Computer::new();
    let code = server.invite("bob").await;
    let mut passwords = vec!["password123", STRONG, "something else", STRONG, STRONG].into_iter();
    let mut prompt = ScriptedPrompt::new(move |label, said| match word_asked(label) {
        Some(n) => Some(shown_words(said)[n - 1].clone()),
        None => passwords.next().map(String::from),
    });
    account::signup(
        &laptop.paths,
        &mut prompt,
        &laptop.storage(),
        &server.url,
        Some(&code),
        "laptop",
    )
    .await
    .unwrap();
    let transcript = prompt.transcript();
    assert!(transcript.contains("That password is too easy to guess."));
    assert!(transcript.contains("A passphrase of four or more random words"));
    assert!(transcript.contains("The passwords differ; try again."));
}

#[tokio::test]
async fn an_abandoned_signup_leaves_nothing_behind() {
    let server = TestServer::start().await;
    let laptop = Computer::new();
    let code = server.invite("bob").await;
    // The person stops at the first word check.
    let mut prompt = ScriptedPrompt::new(|label, _| {
        if label.starts_with("Word") {
            None
        } else {
            Some(STRONG.into())
        }
    });
    let err = account::signup(
        &laptop.paths,
        &mut prompt,
        &laptop.storage(),
        &server.url,
        Some(&code),
        "laptop",
    )
    .await
    .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Aborted);
    assert!(
        klenba_server::admin::users(&server.state.store)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(config::load(&laptop.paths).unwrap().is_none());
    assert!(laptop.store.is_empty());
    // The invite still works.
    assert!(
        Client::new(&server.url)
            .unwrap()
            .invite(&code)
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn an_invalid_invite_fails_before_any_password_prompt() {
    let server = TestServer::start().await;
    let laptop = Computer::new();
    let mut prompt = ScriptedPrompt::new(person(STRONG));
    let err = account::signup(
        &laptop.paths,
        &mut prompt,
        &laptop.storage(),
        &server.url,
        Some("0000"),
        "laptop",
    )
    .await
    .unwrap_err();
    assert!(
        err.to_string().contains("invite code is not valid"),
        "{err}"
    );
    assert!(prompt.asked.is_empty());
}

#[tokio::test]
async fn a_wrong_word_is_named_and_asked_again() {
    let server = TestServer::start().await;
    let laptop = Computer::new();
    let code = server.invite("bob").await;
    let mut wrong_once = true;
    let mut prompt = ScriptedPrompt::new(move |label, said| match word_asked(label) {
        Some(_) if wrong_once => {
            wrong_once = false;
            Some("zzzz".into())
        }
        Some(n) => Some(
            shown_words(said)[n - 1]
                .to_uppercase()
                .chars()
                .take(4)
                .collect(),
        ),
        None => Some(STRONG.into()),
    });
    account::signup(
        &laptop.paths,
        &mut prompt,
        &laptop.storage(),
        &server.url,
        Some(&code),
        "laptop",
    )
    .await
    .unwrap();
    let first_word =
        word_asked(prompt.asked.iter().find(|l| l.starts_with("Word")).unwrap()).unwrap();
    assert!(
        prompt
            .transcript()
            .contains(&format!("Word {first_word} is not right"))
    );
}

// ---- 4.2 login ------------------------------------------------------------------------------

#[tokio::test]
async fn login_from_a_second_computer() {
    let server = TestServer::start().await;
    let (laptop, desktop) = (Computer::new(), Computer::new());
    sign_up(&server, &laptop, "bob").await;
    log_in(&server, &desktop, "bob", STRONG).await.unwrap();
    let mut prompt = ScriptedPrompt::new(|_, _| None);
    let devices = account::list_devices(&desktop.paths, &mut prompt, desktop.store())
        .await
        .unwrap();
    assert_eq!(devices.len(), 2);
    assert!(prompt.transcript().contains("(this computer)"));
}

#[tokio::test]
async fn wrong_passwords_and_throttling() {
    let server = TestServer::start().await;
    let (laptop, other) = (Computer::new(), Computer::new());
    sign_up(&server, &laptop, "bob").await;
    let err = log_in(&server, &other, "bob", "not the password")
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "wrong username or password");
    assert!(config::load(&other.paths).unwrap().is_none() && other.store.is_empty());
    let err = log_in(&server, &other, "nobody", "whatever")
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "wrong username or password");
    for _ in 0..9 {
        let _ = log_in(&server, &other, "bob", "not the password").await;
    }
    let err = log_in(&server, &other, "bob", STRONG).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "too many attempts; try again in 15 minutes"
    );
}

#[tokio::test]
async fn plain_http_to_another_host_is_refused_before_contacting_it() {
    let computer = Computer::new();
    let mut prompt = ScriptedPrompt::new(person(STRONG));
    let err = account::login(
        &computer.paths,
        &mut prompt,
        &computer.storage(),
        "http://files.example.org",
        "bob",
        "x",
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("needs HTTPS"), "{err}");
    assert!(prompt.asked.is_empty());
}

// ---- 4.3 recover ----------------------------------------------------------------------------

#[tokio::test]
async fn recover_with_the_words() {
    let server = TestServer::start().await;
    let (laptop, new_laptop, elsewhere) = (Computer::new(), Computer::new(), Computer::new());
    let (_, words) = sign_up(&server, &laptop, "bob").await;
    let phrase = words.join(" ");
    let mut prompt = ScriptedPrompt::new(move |label, _| {
        Some(if label.starts_with("Recovery key") {
            phrase.clone()
        } else {
            STRONGER.into()
        })
    });
    account::recover(
        &new_laptop.paths,
        &mut prompt,
        &new_laptop.storage(),
        &server.url,
        "bob",
        "new laptop",
    )
    .await
    .unwrap();
    assert_eq!(
        prompt.hidden.first().map(String::as_str),
        Some("Recovery key (the 24 words): "),
        "the words are not shown as they are typed"
    );
    assert!(
        prompt
            .transcript()
            .contains("Your other devices are still signed in")
    );
    // The old laptop is still signed in.
    let mut quiet = ScriptedPrompt::new(|_, _| None);
    assert!(
        account::status(&laptop.paths, &mut quiet, laptop.store(), false)
            .await
            .is_ok()
    );
    // New password works, old fails.
    assert!(log_in(&server, &elsewhere, "bob", STRONG).await.is_err());
    log_in(&server, &elsewhere, "bob", STRONGER).await.unwrap();
}

#[tokio::test]
async fn mistyped_words_fail_before_contacting_the_server() {
    let computer = Computer::new();
    let mut prompt = ScriptedPrompt::new(|_, _| Some("abandon ".repeat(24)));
    // Nothing is listening at this address: reaching the network would be a different error.
    let err = account::recover(
        &computer.paths,
        &mut prompt,
        &computer.storage(),
        "http://127.0.0.1:9",
        "bob",
        "x",
    )
    .await
    .unwrap_err();
    assert!(
        err.to_string().contains("recovery key was mistyped"),
        "{err}"
    );
}

// ---- 4.4 logout -----------------------------------------------------------------------------

#[tokio::test]
async fn logout_revokes_then_forgets() {
    let server = TestServer::start().await;
    let laptop = Computer::new();
    sign_up(&server, &laptop, "bob").await;
    let token_client = account::session(&laptop.paths, laptop.store())
        .await
        .unwrap()
        .client;
    let mut prompt = ScriptedPrompt::new(|_, _| None);
    account::logout(&laptop.paths, &mut prompt, laptop.store(), false)
        .await
        .unwrap();
    assert_eq!(
        token_client.account().await.unwrap_err().status(),
        Some(401)
    );
    assert!(laptop.store.is_empty());
    assert!(config::load(&laptop.paths).unwrap().is_none());
}

#[tokio::test]
async fn logout_when_the_server_is_unreachable() {
    let server = TestServer::start().await;
    let laptop = Computer::new();
    sign_up(&server, &laptop, "bob").await;
    drop(server);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let mut prompt = ScriptedPrompt::new(|_, _| None);
    let err = account::logout(&laptop.paths, &mut prompt, laptop.store(), false)
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Server);
    assert!(err.to_string().contains("nothing was changed"));
    assert!(config::load(&laptop.paths).unwrap().is_some() && !laptop.store.is_empty());

    account::logout(&laptop.paths, &mut prompt, laptop.store(), true)
        .await
        .unwrap();
    assert!(prompt.transcript().contains("klenba devices revoke"));
    assert!(config::load(&laptop.paths).unwrap().is_none() && laptop.store.is_empty());
}

// ---- 4.5 password and recovery key -------------------------------------------------------------

#[tokio::test]
async fn changing_the_password() {
    let server = TestServer::start().await;
    let (laptop, other) = (Computer::new(), Computer::new());
    sign_up(&server, &laptop, "bob").await;

    let mut wrong = ScriptedPrompt::new(|label, _| {
        Some(if label.starts_with("Current") {
            "nope".into()
        } else {
            STRONGER.into()
        })
    });
    let err = account::change_password(&laptop.paths, &mut wrong, laptop.store())
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "wrong password");
    log_in(&server, &other, "bob", STRONG).await.unwrap();
    account::logout(
        &other.paths,
        &mut ScriptedPrompt::new(|_, _| None),
        other.store(),
        false,
    )
    .await
    .unwrap();

    let mut prompt = ScriptedPrompt::new(|label, _| {
        Some(if label.starts_with("Current") {
            STRONG.into()
        } else {
            STRONGER.into()
        })
    });
    account::change_password(&laptop.paths, &mut prompt, laptop.store())
        .await
        .unwrap();
    assert!(log_in(&server, &other, "bob", STRONG).await.is_err());
    log_in(&server, &other, "bob", STRONGER).await.unwrap();
}

#[tokio::test]
async fn replacing_the_recovery_key() {
    let server = TestServer::start().await;
    let (laptop, recovering) = (Computer::new(), Computer::new());
    let (_, old_words) = sign_up(&server, &laptop, "bob").await;
    let mut prompt = ScriptedPrompt::new(person(STRONG));
    account::replace_recovery_key(&laptop.paths, &mut prompt, laptop.store())
        .await
        .unwrap();
    let new_words = shown_words(&prompt.said);
    assert_ne!(new_words, old_words);
    assert!(prompt.transcript().contains("The old one no longer works."));

    let recover_with = |words: Vec<String>| {
        let phrase = words.join(" ");
        ScriptedPrompt::new(move |label, _| {
            Some(if label.starts_with("Recovery key") {
                phrase.clone()
            } else {
                STRONGER.into()
            })
        })
    };
    let mut old = recover_with(old_words);
    let err = account::recover(
        &recovering.paths,
        &mut old,
        &recovering.storage(),
        &server.url,
        "bob",
        "x",
    )
    .await
    .unwrap_err();
    assert_eq!(err.to_string(), "wrong username or recovery key");
    let mut new = recover_with(new_words);
    account::recover(
        &recovering.paths,
        &mut new,
        &recovering.storage(),
        &server.url,
        "bob",
        "x",
    )
    .await
    .unwrap();
}

// ---- 4.6 devices and status ---------------------------------------------------------------------

#[tokio::test]
async fn revoking_another_device_by_prefix() {
    let server = TestServer::start().await;
    let (laptop, desktop) = (Computer::new(), Computer::new());
    sign_up(&server, &laptop, "bob").await;
    log_in(&server, &desktop, "bob", STRONG).await.unwrap();
    let desktop_id = config::load(&desktop.paths).unwrap().unwrap().device_id;
    let laptop_id = config::load(&laptop.paths).unwrap().unwrap().device_id;
    let mut prompt = ScriptedPrompt::new(|_, _| None);

    let err = account::revoke_device(
        &laptop.paths,
        &mut prompt,
        laptop.store(),
        &laptop_id.to_hex()[..8],
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("use `klenba logout`"));
    assert!(
        account::revoke_device(&laptop.paths, &mut prompt, laptop.store(), "abc")
            .await
            .is_err()
    );

    account::revoke_device(
        &laptop.paths,
        &mut prompt,
        laptop.store(),
        &desktop_id.to_hex()[..8],
    )
    .await
    .unwrap();
    let mut quiet = ScriptedPrompt::new(|_, _| None);
    let err = account::status(&desktop.paths, &mut quiet, desktop.store(), false)
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Auth);
}

#[tokio::test]
async fn status_without_the_server() {
    let mut server = TestServer::start().await;
    let laptop = Computer::new();
    sign_up(&server, &laptop, "bob").await;
    server.stop().await;

    let mut quiet = ScriptedPrompt::new(|_, _| None);
    let account = account::status(&laptop.paths, &mut quiet, laptop.store(), false)
        .await
        .unwrap();
    assert!(account.is_none(), "nothing from the server");
    let shown = quiet.transcript();
    for line in [
        format!("Signed in as bob on {}", server.url),
        "This computer: laptop (".to_owned(),
        "Storage: unknown; the server can't be reached right now (".to_owned(),
        format!(
            "Versions: this klenba {}, server unknown",
            env!("KLENBA_COMMIT")
        ),
        "Background sync: not running".to_owned(),
    ] {
        assert!(shown.contains(&line), "{line:?} missing from:\n{shown}");
    }

    // Back again: the storage as usual.
    server.restart().await;
    let mut quiet = ScriptedPrompt::new(|_, _| None);
    account::status(&laptop.paths, &mut quiet, laptop.store(), false)
        .await
        .unwrap()
        .unwrap();
    let shown = quiet.transcript();
    assert!(shown.contains("Storage: 0 B of unlimited"), "{shown}");
    // The home server reports no version.
    let versions = format!(
        "Versions: this klenba {}, server unknown",
        env!("KLENBA_COMMIT")
    );
    assert!(shown.contains(&versions), "{shown}");
}

#[tokio::test]
async fn status_when_not_signed_in() {
    let computer = Computer::new();
    let mut prompt = ScriptedPrompt::new(|_, _| None);
    let err = account::status(&computer.paths, &mut prompt, computer.store(), false)
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::NotSignedIn);
    assert!(err.to_string().contains("klenba signup") && err.to_string().contains("klenba login"));
}

// ---- 4.7 choosing where keys are kept -------------------------------------------------------------

#[tokio::test]
async fn no_keyring_stops_before_anything_is_created() {
    let server = TestServer::start().await;
    let computer = Computer::new();
    let no_keyring = Storage {
        store: Arc::new(MemoryKeyStore::unavailable()),
        kind: KeyStorage::Keychain,
    };
    let code = server.invite("bob").await;
    let mut prompt = ScriptedPrompt::new(person(STRONG));
    let err = account::signup(
        &computer.paths,
        &mut prompt,
        &no_keyring,
        &server.url,
        Some(&code),
        "x",
    )
    .await
    .unwrap_err();
    assert_eq!(err.kind, ErrorKind::KeyStore);
    assert!(err.to_string().contains("--key-file"));
    assert!(prompt.asked.is_empty(), "stopped before asking anything");
    assert!(
        klenba_server::admin::users(&server.state.store)
            .await
            .unwrap()
            .is_empty()
    );

    sign_up(&server, &Computer::new(), "carol").await;
    let before = device_count(&server).await;
    let mut prompt = ScriptedPrompt::new(person(STRONG));
    let err = account::login(
        &computer.paths,
        &mut prompt,
        &no_keyring,
        &server.url,
        "carol",
        "x",
    )
    .await
    .unwrap_err();
    assert_eq!(err.kind, ErrorKind::KeyStore);
    assert_eq!(device_count(&server).await, before, "no device created");
    assert!(config::load(&computer.paths).unwrap().is_none());
}

#[tokio::test]
async fn the_key_file_is_chosen_explicitly_and_remembered() {
    let server = TestServer::start().await;
    let computer = Computer::new();
    let key_file = computer.paths.key_file();
    let storage = Storage {
        store: Arc::new(KeyFileStore::new(key_file.clone())),
        kind: KeyStorage::KeyFile,
    };
    let code = server.invite("bob").await;
    let mut prompt = ScriptedPrompt::new(person(STRONG));
    account::signup(
        &computer.paths,
        &mut prompt,
        &storage,
        &server.url,
        Some(&code),
        "server",
    )
    .await
    .unwrap();
    assert!(prompt.said[0].starts_with("Warning: your device keys will be kept in a file"));
    assert_eq!(
        config::load(&computer.paths).unwrap().unwrap().key_storage,
        KeyStorage::KeyFile
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&key_file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let store: Arc<dyn KeyStore> = Arc::new(KeyFileStore::new(key_file.clone()));
    let mut quiet = ScriptedPrompt::new(|_, _| None);
    account::status(&computer.paths, &mut quiet, store.clone(), false)
        .await
        .unwrap();
    account::logout(&computer.paths, &mut quiet, store, false)
        .await
        .unwrap();
    assert!(!key_file.exists());
}
