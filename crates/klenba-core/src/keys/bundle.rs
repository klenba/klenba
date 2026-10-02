use super::namespace::NamespaceKey;
use super::password::{Argon2Params, PasswordKeys, SALT_LEN};
use super::recovery::RecoveryKey;
use super::{AuthKey, MasterKey, PrivateKey, public_key_of};
use crate::cbor::{self, Value};
use crate::envelope::{self, Context, WrappedKeyKind};
use crate::secret::Secret32;
use crate::{Error, KeyId, NamespaceId, UserId, labels, random};

/// Bundles from before the generation and the MAC: still read, never written.
const BUNDLE_V1: u64 = 1;
/// Bundles with a generation, and a MAC over everything else in them.
const BUNDLE_V2: u64 = 2;

/// A user's wrapped keys, as stored on the server and fetched by each new device.
///
/// Holds nothing the server can use to decrypt: every secret in it is wrapped, and the
/// auth keys are not in it at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyBundle {
    pub user_id: UserId,
    pub master_key_id: KeyId,
    pub password: PasswordSlot,
    pub recovery: RecoverySlot,
    pub namespace_keys: Vec<WrappedNamespaceKey>,
    pub keypair: WrappedKeyPair,
    /// Raised by every change of the password or the recovery key, so that a client can
    /// refuse a bundle older than one it has unlocked: a server cannot roll a change back.
    /// 0 for a version 1 bundle.
    pub generation: u64,
    /// A MAC over the rest of the bundle, keyed by the master key, so that the server can
    /// change nothing in it, the generation and namespace IDs among them. None only for a
    /// version 1 bundle, which is written as one until its next change.
    pub mac: Option<[u8; 32]>,
}

/// The master key, wrapped under a key derived from the password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswordSlot {
    pub salt: [u8; SALT_LEN],
    pub params: Argon2Params,
    /// Identifies this password; changes whenever the password does.
    pub key_id: KeyId,
    pub wrapped_master: Vec<u8>,
}

/// The master key, wrapped under a key derived from the recovery key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoverySlot {
    /// Identifies the current recovery key; changes when it is regenerated.
    pub key_id: KeyId,
    pub wrapped_master: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappedNamespaceKey {
    pub namespace_id: NamespaceId,
    pub key_id: KeyId,
    pub wrapped: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappedKeyPair {
    pub key_id: KeyId,
    pub public_key: [u8; 32],
    pub wrapped_private: Vec<u8>,
}

/// Everything account creation produces.
#[derive(Debug)]
pub struct NewAccount {
    /// Show to the user once. Never sent anywhere.
    pub recovery_key: RecoveryKey,
    /// Send to the server once, so it can store a verifier for the password.
    pub password_auth_key: AuthKey,
    /// Send to the server once, so it can store a verifier for the recovery key.
    pub recovery_auth_key: AuthKey,
    /// Store on the server.
    pub bundle: KeyBundle,
}

/// Generates every key for a new account whose root namespace is `namespace_id`.
pub fn create_account(
    user_id: UserId,
    namespace_id: NamespaceId,
    password: &str,
    params: Argon2Params,
) -> Result<NewAccount, Error> {
    let master = MasterKey {
        user_id,
        id: KeyId::random(),
        secret: Secret32::random(),
    };
    let (password_slot, password_auth_key) = password_slot(&master, password, params)?;
    let recovery_key = RecoveryKey::generate();
    let recovery = recovery_slot(&master, &recovery_key);
    let namespace_key = NamespaceKey::generate(namespace_id);
    let private = Secret32::random();
    let keypair_id = KeyId::random();
    let bundle = KeyBundle {
        user_id,
        master_key_id: master.id,
        password: password_slot,
        recovery,
        namespace_keys: vec![WrappedNamespaceKey {
            namespace_id,
            key_id: namespace_key.id(),
            wrapped: wrap(
                &master,
                WrappedKeyKind::Namespace,
                namespace_key.id(),
                namespace_key.secret(),
            ),
        }],
        keypair: WrappedKeyPair {
            key_id: keypair_id,
            public_key: public_key_of(&private),
            wrapped_private: wrap(&master, WrappedKeyKind::X25519Private, keypair_id, &private),
        },
        generation: 0,
        mac: None,
    }
    .sealed(&master, 1);
    Ok(NewAccount {
        recovery_auth_key: recovery_key.auth_key(),
        recovery_key,
        password_auth_key,
        bundle,
    })
}

impl KeyBundle {
    /// Derives the password keys for this bundle's salt and parameters.
    pub fn password_keys(&self, password: &str) -> Result<PasswordKeys, Error> {
        PasswordKeys::derive(password, &self.password.salt, self.password.params)
    }

    /// Unwraps the master key with keys derived from the password.
    pub fn unlock_with_password(&self, keys: &PasswordKeys) -> Result<MasterKey, Error> {
        self.unwrap_master(
            &keys.kek,
            self.password.key_id,
            WrappedKeyKind::MasterByPassword,
            &self.password.wrapped_master,
        )
    }

    /// Unwraps the master key with the recovery key.
    pub fn unlock_with_recovery_key(&self, recovery_key: &RecoveryKey) -> Result<MasterKey, Error> {
        self.unwrap_master(
            &recovery_key.kek(),
            self.recovery.key_id,
            WrappedKeyKind::MasterByRecovery,
            &self.recovery.wrapped_master,
        )
    }

    fn unwrap_master(
        &self,
        kek: &Secret32,
        slot_key_id: KeyId,
        kind: WrappedKeyKind,
        wrapped: &[u8],
    ) -> Result<MasterKey, Error> {
        let context = Context::WrappedKey {
            kind,
            owner: self.user_id,
            key_id: self.master_key_id,
        };
        let secret = match envelope::open(kek, slot_key_id, &context, wrapped) {
            Ok(plaintext) => to_secret(&plaintext)?,
            Err(Error::Integrity) => return Err(Error::Authentication),
            Err(other) => return Err(other),
        };
        let master = MasterKey {
            user_id: self.user_id,
            id: self.master_key_id,
            secret,
        };
        self.verify(&master)?;
        Ok(master)
    }

    /// Checks the bundle against the master key: that it is this master key's, and that
    /// nothing in it was changed since the MAC was made. A version 1 bundle has no MAC.
    pub fn verify(&self, master: &MasterKey) -> Result<(), Error> {
        self.check_owner(master)?;
        let Some(mac) = self.mac else {
            return Ok(());
        };
        let expected = self.compute_mac(master);
        let differ = mac
            .iter()
            .zip(expected.iter())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b));
        if differ == 0 {
            Ok(())
        } else {
            Err(Error::Integrity)
        }
    }

    /// This bundle at `generation`, with its MAC made: version 2.
    pub(crate) fn sealed(mut self, master: &MasterKey, generation: u64) -> KeyBundle {
        self.generation = generation;
        self.mac = Some(self.compute_mac(master));
        self
    }

    /// Keyed BLAKE3, with a key derived from the master key, over the version 2 encoding
    /// of everything but the MAC.
    fn compute_mac(&self, master: &MasterKey) -> [u8; 32] {
        let key = super::hkdf(master.secret.expose(), labels::BUNDLE_MAC);
        let body = cbor::encode(&self.body(BUNDLE_V2));
        *blake3::keyed_hash(key.expose(), &body).as_bytes()
    }

    /// Unwraps the key of one namespace.
    pub fn namespace_key(
        &self,
        master: &MasterKey,
        namespace_id: NamespaceId,
    ) -> Result<NamespaceKey, Error> {
        self.verify(master)?;
        let entry = self
            .namespace_keys
            .iter()
            .find(|k| k.namespace_id == namespace_id)
            .ok_or(Error::NoNamespaceKey(namespace_id))?;
        let secret = unwrap(
            master,
            WrappedKeyKind::Namespace,
            entry.key_id,
            &entry.wrapped,
        )?;
        Ok(NamespaceKey::from_parts(namespace_id, entry.key_id, secret))
    }

    /// Unwraps the X25519 private key and checks it matches the stored public key.
    pub fn private_key(&self, master: &MasterKey) -> Result<PrivateKey, Error> {
        self.verify(master)?;
        let pair = &self.keypair;
        let secret = unwrap(
            master,
            WrappedKeyKind::X25519Private,
            pair.key_id,
            &pair.wrapped_private,
        )?;
        if public_key_of(&secret) != pair.public_key {
            return Err(Error::Integrity);
        }
        Ok(PrivateKey {
            id: pair.key_id,
            secret,
        })
    }

    /// A new password: new salt, new password key ID, same master key.
    ///
    /// Returns the updated bundle and the new password's auth key for the server.
    pub fn change_password(
        &self,
        master: &MasterKey,
        new_password: &str,
        params: Argon2Params,
    ) -> Result<(KeyBundle, AuthKey), Error> {
        self.verify(master)?;
        let (slot, auth) = password_slot(master, new_password, params)?;
        let mut bundle = self.clone();
        bundle.password = slot;
        Ok((bundle.sealed(master, self.generation + 1), auth))
    }

    /// Sets a new password using the recovery key, without the old password.
    pub fn reset_password(
        &self,
        recovery_key: &RecoveryKey,
        new_password: &str,
        params: Argon2Params,
    ) -> Result<(KeyBundle, AuthKey), Error> {
        let master = self.unlock_with_recovery_key(recovery_key)?;
        self.change_password(&master, new_password, params)
    }

    /// Replaces the recovery key. The previous one stops working.
    ///
    /// Returns the updated bundle, the new recovery key to show the user, and its auth
    /// key for the server.
    pub fn regenerate_recovery_key(
        &self,
        master: &MasterKey,
    ) -> Result<(KeyBundle, RecoveryKey, AuthKey), Error> {
        self.verify(master)?;
        let recovery_key = RecoveryKey::generate();
        let mut bundle = self.clone();
        bundle.recovery = recovery_slot(master, &recovery_key);
        let auth = recovery_key.auth_key();
        Ok((
            bundle.sealed(master, self.generation + 1),
            recovery_key,
            auth,
        ))
    }

    fn check_owner(&self, master: &MasterKey) -> Result<(), Error> {
        if master.user_id != self.user_id || master.id != self.master_key_id {
            return Err(Error::KeyMismatch {
                expected: self.master_key_id,
                found: master.id,
            });
        }
        Ok(())
    }

    /// Deterministic CBOR, for storage on the server: version 2 when the bundle has a
    /// MAC, otherwise version 1, exactly as it was read.
    pub fn encode(&self) -> Vec<u8> {
        let mut value = self.body(if self.mac.is_some() {
            BUNDLE_V2
        } else {
            BUNDLE_V1
        });
        if let (Some(mac), Value::Map(entries)) = (self.mac, &mut value) {
            entries.push((Value::text("mac"), Value::bytes(&mac)));
        }
        cbor::encode(&value)
    }

    /// The bundle's map, without the MAC: `version` 2 includes the generation.
    fn body(&self, version: u64) -> Value {
        let p = &self.password;
        let mut value = Value::map([
            ("v", Value::Uint(version)),
            ("user_id", Value::bytes(self.user_id.as_bytes())),
            ("master_key_id", Value::bytes(self.master_key_id.as_bytes())),
            (
                "password",
                Value::map([
                    ("salt", Value::bytes(&p.salt)),
                    ("m_kib", Value::Uint(p.params.memory_kib.into())),
                    ("t", Value::Uint(p.params.iterations.into())),
                    ("p", Value::Uint(p.params.parallelism.into())),
                    ("key_id", Value::bytes(p.key_id.as_bytes())),
                    ("wrapped_master", Value::bytes(&p.wrapped_master)),
                ]),
            ),
            (
                "recovery",
                Value::map([
                    ("key_id", Value::bytes(self.recovery.key_id.as_bytes())),
                    (
                        "wrapped_master",
                        Value::bytes(&self.recovery.wrapped_master),
                    ),
                ]),
            ),
            (
                "namespace_keys",
                Value::Array(
                    self.namespace_keys
                        .iter()
                        .map(|k| {
                            Value::map([
                                ("namespace_id", Value::bytes(k.namespace_id.as_bytes())),
                                ("key_id", Value::bytes(k.key_id.as_bytes())),
                                ("wrapped", Value::bytes(&k.wrapped)),
                            ])
                        })
                        .collect(),
                ),
            ),
            (
                "keypair",
                Value::map([
                    ("key_id", Value::bytes(self.keypair.key_id.as_bytes())),
                    ("public_key", Value::bytes(&self.keypair.public_key)),
                    (
                        "wrapped_private",
                        Value::bytes(&self.keypair.wrapped_private),
                    ),
                ]),
            ),
        ]);
        if let (true, Value::Map(entries)) = (version >= BUNDLE_V2, &mut value) {
            entries.push((Value::text("generation"), Value::Uint(self.generation)));
        }
        value
    }

    pub fn decode(bytes: &[u8]) -> Result<KeyBundle, Error> {
        let mut f = cbor::decode(bytes)?.into_fields("bundle")?;
        let version = f.required("v")?.into_u64("v")?;
        let (generation, mac) = match version {
            BUNDLE_V1 => (0, None),
            BUNDLE_V2 => (
                f.required("generation")?.into_u64("generation")?,
                Some(f.required("mac")?.into_byte_array("mac")?),
            ),
            other => return Err(Error::UnsupportedBundleVersion(other)),
        };
        let mut p = f.required("password")?.into_fields("password")?;
        let password = PasswordSlot {
            salt: p.required("salt")?.into_byte_array("salt")?,
            params: Argon2Params {
                memory_kib: p.required("m_kib")?.into_u32("m_kib")?,
                iterations: p.required("t")?.into_u32("t")?,
                parallelism: p.required("p")?.into_u32("p")?,
            },
            key_id: key_id(p.required("key_id")?, "password.key_id")?,
            wrapped_master: p.required("wrapped_master")?.into_bytes("wrapped_master")?,
        };
        let mut r = f.required("recovery")?.into_fields("recovery")?;
        let recovery = RecoverySlot {
            key_id: key_id(r.required("key_id")?, "recovery.key_id")?,
            wrapped_master: r.required("wrapped_master")?.into_bytes("wrapped_master")?,
        };
        let namespace_keys = f
            .required("namespace_keys")?
            .into_array("namespace_keys")?
            .into_iter()
            .map(|item| {
                let mut n = item.into_fields("namespace_keys[]")?;
                Ok(WrappedNamespaceKey {
                    namespace_id: NamespaceId::from_bytes(
                        n.required("namespace_id")?
                            .into_byte_array("namespace_id")?,
                    ),
                    key_id: key_id(n.required("key_id")?, "namespace_keys[].key_id")?,
                    wrapped: n.required("wrapped")?.into_bytes("wrapped")?,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let mut k = f.required("keypair")?.into_fields("keypair")?;
        let keypair = WrappedKeyPair {
            key_id: key_id(k.required("key_id")?, "keypair.key_id")?,
            public_key: k.required("public_key")?.into_byte_array("public_key")?,
            wrapped_private: k
                .required("wrapped_private")?
                .into_bytes("wrapped_private")?,
        };
        Ok(KeyBundle {
            user_id: UserId::from_bytes(f.required("user_id")?.into_byte_array("user_id")?),
            master_key_id: key_id(f.required("master_key_id")?, "master_key_id")?,
            password,
            recovery,
            namespace_keys,
            keypair,
            generation,
            mac,
        })
    }
}

fn key_id(value: Value, field: &str) -> Result<KeyId, Error> {
    Ok(KeyId::from_bytes(value.into_byte_array(field)?))
}

fn password_slot(
    master: &MasterKey,
    password: &str,
    params: Argon2Params,
) -> Result<(PasswordSlot, AuthKey), Error> {
    let salt: [u8; SALT_LEN] = random::array();
    let keys = PasswordKeys::derive(password, &salt, params)?;
    let key_id = KeyId::random();
    let wrapped_master = envelope::seal(
        &keys.kek,
        key_id,
        &Context::WrappedKey {
            kind: WrappedKeyKind::MasterByPassword,
            owner: master.user_id,
            key_id: master.id,
        },
        master.secret.expose(),
    );
    let slot = PasswordSlot {
        salt,
        params,
        key_id,
        wrapped_master,
    };
    Ok((slot, keys.auth))
}

fn recovery_slot(master: &MasterKey, recovery_key: &RecoveryKey) -> RecoverySlot {
    let key_id = KeyId::random();
    let wrapped_master = envelope::seal(
        &recovery_key.kek(),
        key_id,
        &Context::WrappedKey {
            kind: WrappedKeyKind::MasterByRecovery,
            owner: master.user_id,
            key_id: master.id,
        },
        master.secret.expose(),
    );
    RecoverySlot {
        key_id,
        wrapped_master,
    }
}

/// Wraps a key under the master key. The header names the master key; the context
/// names the wrapped key's kind, its owner and its ID.
fn wrap(master: &MasterKey, kind: WrappedKeyKind, key_id: KeyId, secret: &Secret32) -> Vec<u8> {
    let context = Context::WrappedKey {
        kind,
        owner: master.user_id,
        key_id,
    };
    envelope::seal(&master.secret, master.id, &context, secret.expose())
}

fn unwrap(
    master: &MasterKey,
    kind: WrappedKeyKind,
    key_id: KeyId,
    wrapped: &[u8],
) -> Result<Secret32, Error> {
    let context = Context::WrappedKey {
        kind,
        owner: master.user_id,
        key_id,
    };
    let plaintext = envelope::open(&master.secret, master.id, &context, wrapped)?;
    to_secret(&plaintext)
}

fn to_secret(plaintext: &[u8]) -> Result<Secret32, Error> {
    Secret32::from_slice(plaintext).ok_or_else(|| Error::malformed("wrapped key is not 32 bytes"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::password::tests::FAST;

    fn account() -> NewAccount {
        create_account(UserId::random(), NamespaceId::random(), "hunter2", FAST).unwrap()
    }

    fn unlock(bundle: &KeyBundle) -> Result<MasterKey, Error> {
        bundle.unlock_with_password(&bundle.password_keys("hunter2").unwrap())
    }

    #[test]
    fn a_new_bundle_is_version_2_at_generation_1_and_round_trips() {
        let a = account();
        assert_eq!(a.bundle.generation, 1);
        assert!(a.bundle.mac.is_some());
        let decoded = KeyBundle::decode(&a.bundle.encode()).unwrap();
        assert_eq!(decoded, a.bundle);
        unlock(&decoded).unwrap();
    }

    #[test]
    fn the_mac_covers_everything_the_server_holds() {
        let a = account();
        let master = unlock(&a.bundle).unwrap();
        let tampered: Vec<KeyBundle> = vec![
            KeyBundle {
                generation: 7,
                ..a.bundle.clone()
            },
            {
                let mut b = a.bundle.clone();
                b.namespace_keys[0].namespace_id = NamespaceId::random();
                b
            },
            {
                let mut b = a.bundle.clone();
                b.keypair.public_key[0] ^= 1;
                b
            },
            {
                let mut b = a.bundle.clone();
                b.password.params = Argon2Params::DEFAULT;
                b
            },
        ];
        for bundle in tampered {
            let decoded = KeyBundle::decode(&bundle.encode()).unwrap();
            assert_eq!(decoded.verify(&master), Err(Error::Integrity));
            let namespace = decoded.namespace_keys[0].namespace_id;
            assert_eq!(
                decoded.namespace_key(&master, namespace).err(),
                Some(Error::Integrity)
            );
        }
    }

    #[test]
    fn every_change_raises_the_generation() {
        let a = account();
        let master = unlock(&a.bundle).unwrap();
        let (changed, _) = a
            .bundle
            .change_password(&master, "correct horse", FAST)
            .unwrap();
        assert_eq!(changed.generation, 2);
        let (regenerated, _, _) = changed.regenerate_recovery_key(&master).unwrap();
        assert_eq!(regenerated.generation, 3);
        regenerated.verify(&master).unwrap();
    }

    #[test]
    fn a_version_1_bundle_is_read_and_becomes_version_2_at_its_next_change() {
        let a = account();
        let master = unlock(&a.bundle).unwrap();
        let v1 = KeyBundle {
            generation: 0,
            mac: None,
            ..a.bundle.clone()
        };
        let read = KeyBundle::decode(&v1.encode()).unwrap();
        assert_eq!((read.generation, read.mac), (0, None));
        assert_eq!(read.encode(), v1.encode(), "written back unchanged");
        unlock(&read).unwrap();
        let (changed, _) = read
            .change_password(&master, "correct horse", FAST)
            .unwrap();
        assert_eq!(changed.generation, 1);
        assert!(changed.mac.is_some());
    }

    #[test]
    fn an_unknown_version_says_so() {
        let mut bytes = account().bundle.encode();
        // The map's first key is "v" (shortest first), with value 2 just after it.
        let at = bytes.windows(2).position(|w| w == [0x61, b'v']).unwrap() + 2;
        assert_eq!(bytes[at], 0x02);
        bytes[at] = 0x09;
        assert_eq!(
            KeyBundle::decode(&bytes).err(),
            Some(Error::UnsupportedBundleVersion(9))
        );
    }

    #[test]
    fn accounts_share_no_keys() {
        let (a, b) = (account(), account());
        let (ma, mb) = (
            a.bundle
                .unlock_with_password(&a.bundle.password_keys("hunter2").unwrap())
                .unwrap(),
            b.bundle
                .unlock_with_password(&b.bundle.password_keys("hunter2").unwrap())
                .unwrap(),
        );
        assert_ne!(ma.secret.expose(), mb.secret.expose());
        assert_ne!(a.recovery_key.to_words(), b.recovery_key.to_words());
        assert_ne!(a.bundle.keypair.public_key, b.bundle.keypair.public_key);
        let ids = |x: &NewAccount| {
            [
                x.bundle.master_key_id,
                x.bundle.password.key_id,
                x.bundle.recovery.key_id,
                x.bundle.namespace_keys[0].key_id,
                x.bundle.keypair.key_id,
            ]
        };
        let (ia, ib) = (ids(&a), ids(&b));
        for id in ia {
            assert!(!ib.contains(&id));
            assert_eq!(ia.iter().filter(|&&x| x == id).count(), 1);
        }
        let na = a
            .bundle
            .namespace_key(&ma, a.bundle.namespace_keys[0].namespace_id)
            .unwrap();
        let nb = b
            .bundle
            .namespace_key(&mb, b.bundle.namespace_keys[0].namespace_id)
            .unwrap();
        assert_ne!(na.secret().expose(), nb.secret().expose());
    }

    #[test]
    fn bundle_round_trips_and_holds_no_auth_keys() {
        let account = account();
        let encoded = account.bundle.encode();
        assert_eq!(KeyBundle::decode(&encoded).unwrap(), account.bundle);
        assert_eq!(
            account.bundle.encode(),
            encoded,
            "encoding is deterministic"
        );
        for auth in [&account.password_auth_key, &account.recovery_auth_key] {
            assert!(!encoded.windows(32).any(|w| w == auth.as_bytes()));
        }
    }

    #[test]
    fn bundle_decoding_rejects_bad_input() {
        let encoded = account().bundle.encode();
        assert!(KeyBundle::decode(&encoded[..encoded.len() - 1]).is_err());
        assert!(
            KeyBundle::decode(&[0xa0]).is_err(),
            "empty map lacks fields"
        );
    }

    #[test]
    fn password_and_recovery_key_unlock_the_same_master_key() {
        let account = account();
        let bundle = &account.bundle;
        let by_password = bundle.unlock_with_password(&bundle.password_keys("hunter2").unwrap());
        let by_recovery = bundle.unlock_with_recovery_key(&account.recovery_key);
        let (a, b) = (by_password.unwrap(), by_recovery.unwrap());
        assert_eq!(a.secret.expose(), b.secret.expose());
        assert_eq!(a.id(), bundle.master_key_id);
    }

    #[test]
    fn wrong_password_is_an_authentication_error() {
        let bundle = account().bundle;
        let keys = bundle.password_keys("hunter3").unwrap();
        assert_eq!(
            bundle.unlock_with_password(&keys).unwrap_err(),
            Error::Authentication
        );
        let other = RecoveryKey::generate();
        assert_eq!(
            bundle.unlock_with_recovery_key(&other).unwrap_err(),
            Error::Authentication
        );
    }

    #[test]
    fn auth_key_cannot_unwrap() {
        let bundle = account().bundle;
        let keys = bundle.password_keys("hunter2").unwrap();
        let as_kek = PasswordKeys {
            kek: keys.auth.0.clone(),
            auth: AuthKey(keys.auth.0.clone()),
        };
        assert_eq!(
            bundle.unlock_with_password(&as_kek).unwrap_err(),
            Error::Authentication
        );
    }

    #[test]
    fn unwraps_namespace_and_private_keys() {
        let account = account();
        let bundle = &account.bundle;
        let master = bundle
            .unlock_with_recovery_key(&account.recovery_key)
            .unwrap();
        let ns = bundle.namespace_keys[0].namespace_id;
        let key = bundle.namespace_key(&master, ns).unwrap();
        assert_eq!(
            (key.namespace_id(), key.id()),
            (ns, bundle.namespace_keys[0].key_id)
        );
        let private = bundle.private_key(&master).unwrap();
        assert_eq!(private.public_key(), bundle.keypair.public_key);
        assert!(
            bundle
                .namespace_key(&master, NamespaceId::random())
                .is_err()
        );
    }

    #[test]
    fn wrapped_keys_are_not_interchangeable() {
        let account = account();
        let master = account
            .bundle
            .unlock_with_recovery_key(&account.recovery_key)
            .unwrap();
        let mut bundle = account.bundle.clone();
        bundle.namespace_keys[0].wrapped = bundle.keypair.wrapped_private.clone();
        bundle.namespace_keys[0].key_id = bundle.keypair.key_id;
        let ns = bundle.namespace_keys[0].namespace_id;
        assert_eq!(
            bundle.namespace_key(&master, ns).unwrap_err(),
            Error::Integrity
        );
    }

    #[test]
    fn swapped_public_key_is_detected() {
        let account = account();
        let master = account
            .bundle
            .unlock_with_recovery_key(&account.recovery_key)
            .unwrap();
        let mut bundle = account.bundle.clone();
        bundle.keypair.public_key = [9; 32];
        assert_eq!(bundle.private_key(&master).unwrap_err(), Error::Integrity);
    }

    #[test]
    fn password_change_keeps_master_and_data() {
        let account = account();
        let old = &account.bundle;
        let master = old
            .unlock_with_password(&old.password_keys("hunter2").unwrap())
            .unwrap();
        let ns = old.namespace_keys[0].namespace_id;
        let before = old.namespace_key(&master, ns).unwrap();

        let (new, auth) = old.change_password(&master, "new password", FAST).unwrap();
        assert_ne!(new.password.salt, old.password.salt);
        assert_ne!(new.password.key_id, old.password.key_id);
        assert_ne!(auth.as_bytes(), account.password_auth_key.as_bytes());
        assert_eq!(new.recovery, old.recovery);
        assert_eq!(new.namespace_keys, old.namespace_keys);

        let unlocked = new.unlock_with_password(&new.password_keys("new password").unwrap());
        assert_eq!(unlocked.unwrap().secret.expose(), master.secret.expose());
        let old_password = new.password_keys("hunter2").unwrap();
        assert_eq!(
            new.unlock_with_password(&old_password).unwrap_err(),
            Error::Authentication
        );
        let after = new.namespace_key(&master, ns).unwrap();
        assert_eq!(after.secret().expose(), before.secret().expose());
    }

    #[test]
    fn reset_password_with_recovery_key() {
        let account = account();
        let (new, _) = account
            .bundle
            .reset_password(&account.recovery_key, "fresh start", FAST)
            .unwrap();
        let master = new.unlock_with_password(&new.password_keys("fresh start").unwrap());
        let original = account
            .bundle
            .unlock_with_recovery_key(&account.recovery_key)
            .unwrap();
        assert_eq!(master.unwrap().secret.expose(), original.secret.expose());
    }

    #[test]
    fn regenerated_recovery_key_replaces_the_old_one() {
        let account = account();
        let old = &account.bundle;
        let master = old.unlock_with_recovery_key(&account.recovery_key).unwrap();
        let (new, recovery_key, auth) = old.regenerate_recovery_key(&master).unwrap();
        assert_ne!(auth.as_bytes(), account.recovery_auth_key.as_bytes());
        assert_eq!(auth.as_bytes(), recovery_key.auth_key().as_bytes());
        assert_eq!(new.password, old.password);
        let unlocked = new.unlock_with_recovery_key(&recovery_key).unwrap();
        assert_eq!(unlocked.secret.expose(), master.secret.expose());
        assert_eq!(
            new.unlock_with_recovery_key(&account.recovery_key)
                .unwrap_err(),
            Error::Authentication
        );
    }

    #[test]
    fn master_key_survives_device_storage() {
        let account = account();
        let bundle = &account.bundle;
        let master = bundle
            .unlock_with_recovery_key(&account.recovery_key)
            .unwrap();
        let stored = master.to_storage_bytes();
        let rebuilt = MasterKey::from_storage_bytes(master.user_id(), master.id(), &stored);
        let ns = bundle.namespace_keys[0].namespace_id;
        let from_original = bundle.namespace_key(&master, ns).unwrap();
        let from_rebuilt = bundle.namespace_key(&rebuilt, ns).unwrap();
        assert_eq!(
            from_original.secret().expose(),
            from_rebuilt.secret().expose()
        );
        let printed = format!("{rebuilt:?}");
        assert!(printed.contains("<redacted>"));
        let hex: String = stored.iter().map(|b| format!("{b:02x}")).collect();
        assert!(!printed.contains(&hex[..16]), "{printed}");
    }

    #[test]
    fn master_key_from_another_account_is_refused() {
        let (a, b) = (account(), account());
        let master_b = b.bundle.unlock_with_recovery_key(&b.recovery_key).unwrap();
        assert!(matches!(
            a.bundle.change_password(&master_b, "x", FAST),
            Err(Error::KeyMismatch { .. })
        ));
        assert!(a.bundle.regenerate_recovery_key(&master_b).is_err());
    }
}
