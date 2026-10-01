//! Where a signed-in device keeps its secrets: the device token and the master key.
//!
//! The OS keychain by default; a file readable only by the user when they explicitly
//! choose it (headless machines); memory for tests.
//!
//! The keychain also keeps a server owner's admin token for each server, for `klenba
//! admin` ([`TokenStore`]).

use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use klenba_core::keys::MasterKey;
use klenba_core::{KeyId, UserId};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::config::write_atomically;
use crate::error::{Error, ErrorKind, Result};

/// The keychain service name every item is stored under.
pub const SERVICE: &str = "klenba";

/// The keychain service admin tokens are stored under, each named by its server's address.
pub const ADMIN_SERVICE: &str = "klenba-admin";

/// What a device needs to act without asking for the password. Erased on drop.
#[derive(Clone, PartialEq, Eq)]
pub struct DeviceSecrets {
    pub device_token: String,
    pub master_key: Zeroizing<[u8; 32]>,
    pub master_key_id: KeyId,
    pub user_id: UserId,
}

impl Drop for DeviceSecrets {
    fn drop(&mut self) {
        self.device_token.zeroize();
    }
}

impl fmt::Debug for DeviceSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceSecrets")
            .field("master_key_id", &self.master_key_id)
            .field("user_id", &self.user_id)
            .finish_non_exhaustive()
    }
}

#[derive(Serialize, Deserialize)]
struct Stored {
    v: u32,
    device_token: String,
    master_key: String,
    master_key_id: String,
    user_id: String,
}

impl DeviceSecrets {
    pub fn new(device_token: String, master: &MasterKey) -> DeviceSecrets {
        DeviceSecrets {
            device_token,
            master_key: master.to_storage_bytes(),
            master_key_id: master.id(),
            user_id: master.user_id(),
        }
    }

    pub fn master_key(&self) -> MasterKey {
        MasterKey::from_storage_bytes(self.user_id, self.master_key_id, &self.master_key)
    }

    fn encode(&self) -> Zeroizing<Vec<u8>> {
        let stored = Stored {
            v: 1,
            device_token: self.device_token.clone(),
            master_key: STANDARD.encode(*self.master_key),
            master_key_id: self.master_key_id.to_hex(),
            user_id: self.user_id.to_hex(),
        };
        let bytes = serde_json::to_vec(&stored).expect("plain data serializes");
        let mut stored = stored;
        stored.device_token.zeroize();
        stored.master_key.zeroize();
        Zeroizing::new(bytes)
    }

    fn decode(bytes: &[u8]) -> Result<DeviceSecrets> {
        let damaged = || {
            Error::new(
                ErrorKind::KeyStore,
                "the stored device keys are damaged; run `klenba logout --force` and sign in again",
            )
        };
        let mut stored: Stored = serde_json::from_slice(bytes).map_err(|_| damaged())?;
        if stored.v != 1 {
            return Err(damaged());
        }
        let key = Zeroizing::new(STANDARD.decode(&stored.master_key).map_err(|_| damaged())?);
        stored.master_key.zeroize();
        let master_key: [u8; 32] = key.as_slice().try_into().map_err(|_| damaged())?;
        Ok(DeviceSecrets {
            device_token: std::mem::take(&mut stored.device_token),
            master_key: Zeroizing::new(master_key),
            master_key_id: KeyId::from_hex(&stored.master_key_id).ok_or_else(damaged)?,
            user_id: UserId::from_hex(&stored.user_id).ok_or_else(damaged)?,
        })
    }
}

/// Stores one account's device secrets. Calls may block (the keychain can show an unlock
/// dialog), so async code runs them on a blocking thread.
pub trait KeyStore: Send + Sync {
    /// Fails with a clear message if secrets cannot be stored here.
    fn probe(&self) -> Result<()>;
    fn save(&self, account: &str, secrets: &DeviceSecrets) -> Result<()>;
    fn load(&self, account: &str) -> Result<Option<DeviceSecrets>>;
    fn delete(&self, account: &str) -> Result<()>;
}

/// Keeps the server owner's admin token for each server, by the server's address. Calls
/// may block, as [`KeyStore`]'s do.
pub trait TokenStore: Send + Sync {
    fn save_token(&self, server: &str, token: &str) -> Result<()>;
    fn load_token(&self, server: &str) -> Result<Option<Zeroizing<String>>>;
    fn delete_token(&self, server: &str) -> Result<()>;
}

// ---- Memory (tests) ----------------------------------------------------------------------

/// For tests. `unavailable()` behaves like a machine with no keyring.
#[derive(Clone, Default)]
pub struct MemoryKeyStore {
    items: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    tokens: Arc<Mutex<HashMap<String, Zeroizing<String>>>>,
    unavailable: bool,
}

impl MemoryKeyStore {
    pub fn unavailable() -> MemoryKeyStore {
        MemoryKeyStore {
            unavailable: true,
            ..Default::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.items.lock().unwrap().is_empty()
    }
}

impl KeyStore for MemoryKeyStore {
    fn probe(&self) -> Result<()> {
        if self.unavailable {
            Err(no_keyring())
        } else {
            Ok(())
        }
    }

    fn save(&self, account: &str, secrets: &DeviceSecrets) -> Result<()> {
        self.probe()?;
        self.items
            .lock()
            .unwrap()
            .insert(account.to_owned(), secrets.encode().to_vec());
        Ok(())
    }

    fn load(&self, account: &str) -> Result<Option<DeviceSecrets>> {
        self.probe()?;
        self.items
            .lock()
            .unwrap()
            .get(account)
            .map(|b| DeviceSecrets::decode(b))
            .transpose()
    }

    fn delete(&self, account: &str) -> Result<()> {
        self.items.lock().unwrap().remove(account);
        Ok(())
    }
}

impl TokenStore for MemoryKeyStore {
    fn save_token(&self, server: &str, token: &str) -> Result<()> {
        self.probe()?;
        self.tokens
            .lock()
            .unwrap()
            .insert(server.to_owned(), Zeroizing::new(token.to_owned()));
        Ok(())
    }

    fn load_token(&self, server: &str) -> Result<Option<Zeroizing<String>>> {
        self.probe()?;
        Ok(self.tokens.lock().unwrap().get(server).cloned())
    }

    fn delete_token(&self, server: &str) -> Result<()> {
        self.tokens.lock().unwrap().remove(server);
        Ok(())
    }
}

// ---- Key file (explicit opt-in) ---------------------------------------------------------

/// A file readable and writable only by the user.
pub struct KeyFileStore {
    path: PathBuf,
}

/// Shown whenever the key file is chosen.
pub const KEY_FILE_WARNING: &str = "Warning: your device keys will be kept in a file readable only by you. \
Anyone who can read that file, or a backup of it, can decrypt your data. \
Prefer the system keychain when this computer has one.";

impl KeyFileStore {
    pub fn new(path: PathBuf) -> KeyFileStore {
        KeyFileStore { path }
    }

    fn unusable(&self, e: impl fmt::Display) -> Error {
        Error::new(
            ErrorKind::KeyStore,
            format!("cannot use the key file {}: {e}", self.path.display()),
        )
    }
}

impl KeyStore for KeyFileStore {
    fn probe(&self) -> Result<()> {
        let dir = self
            .path
            .parent()
            .expect("the key file lives in a directory");
        std::fs::create_dir_all(dir).map_err(|e| self.unusable(e))
    }

    fn save(&self, _account: &str, secrets: &DeviceSecrets) -> Result<()> {
        self.probe()?;
        write_atomically(&self.path, &secrets.encode(), 0o600)
    }

    fn load(&self, _account: &str) -> Result<Option<DeviceSecrets>> {
        match std::fs::read(&self.path) {
            Ok(bytes) => DeviceSecrets::decode(&Zeroizing::new(bytes)).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(self.unusable(e)),
        }
    }

    fn delete(&self, _account: &str) -> Result<()> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(self.unusable(e)),
        }
    }
}

// ---- The OS keychain --------------------------------------------------------------------

/// macOS Keychain, or the Secret Service on Linux (GNOME Keyring, KWallet).
#[derive(Default)]
pub struct KeychainStore;

fn no_keyring() -> Error {
    Error::new(
        ErrorKind::KeyStore,
        "no system keyring found (is this a headless machine?); run again with --key-file \
         to keep the keys in a file readable only by you",
    )
}

fn keychain_error(e: keyring::Error) -> Error {
    match e {
        keyring::Error::NoStorageAccess(_)
        | keyring::Error::NoDefaultStore
        | keyring::Error::PlatformFailure(_) => no_keyring(),
        other => Error::new(
            ErrorKind::KeyStore,
            format!("the system keyring failed: {other}"),
        ),
    }
}

impl KeyStore for KeychainStore {
    fn probe(&self) -> Result<()> {
        keyring::Entry::store_status()
            .as_ref()
            .map_err(|_| no_keyring())?;
        // Prove it can store and remove an item, not just that it exists.
        let entry = keyring::Entry::new(SERVICE, "klenba-probe").map_err(keychain_error)?;
        entry.set_secret(b"probe").map_err(keychain_error)?;
        entry.delete_credential().map_err(keychain_error)
    }

    fn save(&self, account: &str, secrets: &DeviceSecrets) -> Result<()> {
        let entry = keyring::Entry::new(SERVICE, account).map_err(keychain_error)?;
        entry.set_secret(&secrets.encode()).map_err(keychain_error)
    }

    fn load(&self, account: &str) -> Result<Option<DeviceSecrets>> {
        let entry = keyring::Entry::new(SERVICE, account).map_err(keychain_error)?;
        match entry.get_secret() {
            Ok(bytes) => DeviceSecrets::decode(&Zeroizing::new(bytes)).map(Some),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(keychain_error(e)),
        }
    }

    fn delete(&self, account: &str) -> Result<()> {
        let entry = keyring::Entry::new(SERVICE, account).map_err(keychain_error)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(keychain_error(e)),
        }
    }
}

impl TokenStore for KeychainStore {
    fn save_token(&self, server: &str, token: &str) -> Result<()> {
        let entry = keyring::Entry::new(ADMIN_SERVICE, server).map_err(keychain_error)?;
        entry.set_secret(token.as_bytes()).map_err(keychain_error)
    }

    fn load_token(&self, server: &str) -> Result<Option<Zeroizing<String>>> {
        let entry = keyring::Entry::new(ADMIN_SERVICE, server).map_err(keychain_error)?;
        match entry.get_secret() {
            Ok(bytes) => {
                let token = String::from_utf8(bytes).map_err(|_| {
                    Error::new(ErrorKind::KeyStore, "the stored admin token is damaged")
                })?;
                Ok(Some(Zeroizing::new(token)))
            }
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(keychain_error(e)),
        }
    }

    fn delete_token(&self, server: &str) -> Result<()> {
        let entry = keyring::Entry::new(ADMIN_SERVICE, server).map_err(keychain_error)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(keychain_error(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use klenba_core::NamespaceId;
    use klenba_core::keys::{Argon2Params, create_account};

    use super::*;

    fn secrets() -> DeviceSecrets {
        let account = create_account(
            UserId::random(),
            NamespaceId::random(),
            "pw",
            Argon2Params::MINIMUM,
        )
        .unwrap();
        let master = account
            .bundle
            .unlock_with_recovery_key(&account.recovery_key)
            .unwrap();
        DeviceSecrets::new("token-123".into(), &master)
    }

    fn exercise(store: &dyn KeyStore) {
        let s = secrets();
        store.probe().unwrap();
        assert!(store.load("bob@host").unwrap().is_none());
        store.save("bob@host", &s).unwrap();
        let loaded = store.load("bob@host").unwrap().unwrap();
        assert_eq!(loaded, s);
        assert_eq!(loaded.master_key().id(), s.master_key_id);
        store.delete("bob@host").unwrap();
        assert!(store.load("bob@host").unwrap().is_none());
        store.delete("bob@host").unwrap();
    }

    #[test]
    fn memory_store() {
        exercise(&MemoryKeyStore::default());
        let gone = MemoryKeyStore::unavailable();
        assert_eq!(gone.probe().unwrap_err().kind, ErrorKind::KeyStore);
        assert!(gone.probe().unwrap_err().to_string().contains("--key-file"));
    }

    #[test]
    fn key_file_is_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data").join("key");
        let store = KeyFileStore::new(path.clone());
        exercise(&store);
        store.save("bob@host", &secrets()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        std::fs::write(&path, b"garbage").unwrap();
        assert_eq!(
            store.load("bob@host").unwrap_err().kind,
            ErrorKind::KeyStore
        );
    }

    #[test]
    fn the_real_keychain_when_there_is_one() {
        let store = KeychainStore;
        if store.probe().is_err() {
            eprintln!("skipped: no system keychain available here");
            return;
        }
        let account = format!("klenba-test-{}@localhost", UserId::random());
        let s = secrets();
        store.save(&account, &s).unwrap();
        assert_eq!(store.load(&account).unwrap().unwrap(), s);
        store.delete(&account).unwrap();
        assert!(store.load(&account).unwrap().is_none());
    }

    fn exercise_tokens(store: &dyn TokenStore, server: &str) {
        assert!(store.load_token(server).unwrap().is_none());
        store.save_token(server, "admin-123").unwrap();
        assert_eq!(
            store.load_token(server).unwrap().unwrap().as_str(),
            "admin-123"
        );
        assert!(
            store
                .load_token("https://other.example.org")
                .unwrap()
                .is_none()
        );
        store.delete_token(server).unwrap();
        assert!(store.load_token(server).unwrap().is_none());
        store.delete_token(server).unwrap();
    }

    #[test]
    fn admin_tokens_by_server() {
        let store = MemoryKeyStore::default();
        exercise_tokens(&store, "https://files.example.org");
        store.save_token("https://files.example.org", "t").unwrap();
        assert!(store.is_empty(), "apart from the device keys");
        let gone = MemoryKeyStore::unavailable();
        assert_eq!(
            gone.save_token("https://files.example.org", "t")
                .unwrap_err()
                .kind,
            ErrorKind::KeyStore
        );
        let keychain = KeychainStore;
        if keychain.probe().is_ok() {
            let server = format!("https://klenba-test-{}.localhost", UserId::random());
            exercise_tokens(&keychain, &server);
        }
    }

    #[test]
    fn secrets_stay_out_of_debug_output() {
        let s = secrets();
        let printed = format!("{s:?}");
        assert!(!printed.contains("token-123"), "{printed}");
        let hex: String = s.master_key.iter().map(|b| format!("{b:02x}")).collect();
        assert!(!printed.contains(&hex[..16]));
    }
}
