//! Every request and response against committed sample JSON in `tests/samples/`.
//! The samples double as examples for `docs/protocol.md`. To rewrite them after an
//! intended change: `KLENBA_WRITE_SAMPLES=1 cargo test -p klenba-protocol`.

use std::collections::BTreeMap;
use std::fmt::Debug;

use klenba_core::metadata::EntryKind;
use klenba_core::{ChunkId, EntryId, NameTag, NamespaceId, UserId};
use klenba_protocol::*;
use serde::Serialize;
use serde::de::DeserializeOwned;

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/samples");

fn seq<const N: usize>(start: u8) -> [u8; N] {
    std::array::from_fn(|i| start.wrapping_add(i as u8))
}

fn ns() -> NamespaceId {
    NamespaceId::from_bytes(seq(0x10))
}

fn entry_state(deleted: bool) -> EntryState {
    EntryState {
        entry_id: EntryId::from_bytes(seq(0x30)),
        parent_id: EntryId::ROOT,
        kind: EntryKind::File,
        name_tag: NameTag::from_bytes(seq(0x40)),
        rev: if deleted { 3 } else { 2 },
        deleted,
        encrypted_metadata: if deleted { vec![] } else { vec![1, 2, 3, 4] },
        chunks: if deleted {
            vec![]
        } else {
            vec![ChunkRef {
                id: ChunkId::from_bytes(seq(0x50)),
                len: 2_097_210,
            }]
        },
    }
}

fn check<T>(name: &str, value: T)
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    let path = format!("{DIR}/{name}.json");
    let json = serde_json::to_string_pretty(&value).unwrap() + "\n";
    if std::env::var_os("KLENBA_WRITE_SAMPLES").is_some() {
        std::fs::create_dir_all(DIR).unwrap();
        std::fs::write(&path, &json).unwrap();
    }
    let committed = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("missing {path}; run with KLENBA_WRITE_SAMPLES=1"));
    assert_eq!(
        json, committed,
        "{name}: serialization differs from the sample"
    );
    let parsed: T = serde_json::from_str(&committed).unwrap();
    assert_eq!(
        parsed, value,
        "{name}: sample does not parse back to the value"
    );
}

#[test]
fn export_sample() {
    use klenba_protocol::export::*;
    let user = UserId::from_bytes(seq(0x01));
    let device = DeviceId::from_bytes(seq(0x20));
    check(
        "export",
        Export {
            version: EXPORT_VERSION,
            exported_at: 1_791_000_000,
            secret: seq(0x70),
            accounts: AccountsExport {
                users: vec![ExportedUser {
                    id: user,
                    username: "bob".into(),
                    disabled: false,
                    quota_bytes: Some(10_737_418_240),
                    created_at: 1_790_000_000,
                    password_verifier: seq(0x80),
                    recovery_verifier: seq(0x90),
                    bundle: vec![0xa7, 0x61, 0x76, 0x01],
                    bundle_rev: 2,
                }],
                invites: vec![ExportedInvite {
                    code_hash: seq(0xa0),
                    username: "bob".into(),
                    user_id: user,
                    namespace_id: ns(),
                    created_at: 1_789_900_000,
                    expires_at: 1_790_504_800,
                    used_at: Some(1_790_000_000),
                    quota_bytes: Some(100_000_000_000),
                }],
                devices: vec![ExportedDevice {
                    id: device,
                    user_id: user,
                    name: "laptop".into(),
                    token_hash: seq(0xb0),
                    created_at: 1_790_000_000,
                    last_seen_at: 1_790_500_000,
                }],
                owners: vec![ExportedOwner {
                    namespace: ns(),
                    owner: user,
                }],
                mounts: vec![ExportedMount {
                    user,
                    namespace: ns(),
                    path: "/".into(),
                }],
            },
            namespaces: vec![NamespaceExport {
                id: ns(),
                seq: 2,
                usage_bytes: 2_097_210,
                entries: vec![ExportedEntry {
                    entry_id: EntryId::from_bytes(seq(0x30)),
                    parent_id: EntryId::ROOT,
                    kind: EntryKind::File,
                    name_tag: NameTag::from_bytes(seq(0x40)),
                    rev: 2,
                    deleted: false,
                    seq: 2,
                }],
                revisions: vec![ExportedRevision {
                    entry_id: EntryId::from_bytes(seq(0x30)),
                    rev: 2,
                    seq: 2,
                    parent_id: EntryId::ROOT,
                    kind: EntryKind::File,
                    name_tag: NameTag::from_bytes(seq(0x40)),
                    deleted: false,
                    encrypted_metadata: vec![1, 2, 3, 4],
                    device_id: Some(device),
                    created_at: 1_790_400_000,
                    chunks: vec![ChunkRef {
                        id: ChunkId::from_bytes(seq(0x50)),
                        len: 2_097_210,
                    }],
                }],
                chunks: vec![ExportedChunk {
                    id: ChunkId::from_bytes(seq(0x50)),
                    size: 2_097_210,
                    created_at: 1_790_400_000,
                    blob_name: Some("0123456789abcdef".into()),
                    referenced: true,
                }],
            }],
        },
    );
}

#[test]
fn admin_samples() {
    check(
        "admin_invite_request",
        AdminInviteRequest {
            username: "bob".into(),
            quota_bytes: Some(100_000_000_000),
        },
    );
    check(
        "admin_invite_response",
        AdminInviteResponse {
            code: "0123456789abcdef0123456789abcdef".into(),
            expires_at: 1_700_604_800,
        },
    );
    check(
        "admin_users",
        AdminUsersResponse {
            users: vec![
                AdminUser {
                    username: "alice".into(),
                    disabled: false,
                    usage_bytes: 1_048_576,
                    quota_bytes: Some(10_737_418_240),
                    devices: 2,
                },
                AdminUser {
                    username: "bob".into(),
                    disabled: true,
                    usage_bytes: 0,
                    quota_bytes: None,
                    devices: 0,
                },
            ],
        },
    );
    check("admin_reserved", AdminReservedResponse { reserved: true });
    check(
        "admin_disabled_request",
        AdminDisabledRequest { disabled: true },
    );
    check(
        "admin_quota_request",
        AdminQuotaRequest {
            quota_bytes: Some(10_737_418_240),
        },
    );
    check(
        "admin_backups",
        AdminBackupsResponse {
            backups: vec![AdminBackup {
                name: "20261001T030000Z".into(),
                taken_at: 1_790_823_600,
                size: 48_213,
            }],
        },
    );
    check(
        "admin_backup_response",
        AdminBackupResponse {
            name: "20261001T030000Z".into(),
        },
    );

    use klenba_protocol::export::*;
    let report = ImportReport {
        users: 2,
        invites: 1,
        devices: 3,
        namespaces: vec![NamespaceReport {
            id: ns(),
            seq: 42,
            usage_bytes: 2_097_210,
            entries: 7,
            revisions: 12,
            chunks: 3,
        }],
    };
    check("admin_import_report", report.clone());
    check("admin_imported", Imported::AlreadyThere);
    check(
        "admin_backup_check",
        BackupCheck {
            taken_at: 1_790_823_600,
            holds: report.clone(),
            refused: None,
            already_there: false,
        },
    );
    check(
        "admin_restored",
        Restored {
            taken_at: 1_790_823_600,
            backup: report.clone(),
            server: report,
        },
    );
}

#[test]
fn account_samples() {
    check(
        "error",
        ErrorBody {
            error: ErrorCode::Throttled,
            message: "too many failed attempts".into(),
        },
    );
    check(
        "invite",
        InviteInfo {
            username: "bob".into(),
            user_id: UserId::from_bytes(seq(0x01)),
            namespace_id: ns(),
        },
    );
    check(
        "signup_request",
        SignupRequest {
            invite_code: "0123456789abcdef0123456789abcdef".into(),
            bundle: vec![0xa7, 0x61, 0x76, 0x01],
            password_auth_key: seq(0x60),
            recovery_auth_key: seq(0x80),
            device_name: "laptop".into(),
        },
    );
    check(
        "device_session",
        DeviceSession {
            device_id: DeviceId::from_bytes(seq(0x20)),
            device_token: "k3Jv1r0e2nV0b9Y1c6W8l4Q2x7P5s0Z3u9M1t6A8d2E".into(),
        },
    );
    check(
        "prelogin_request",
        PreloginRequest {
            username: "bob".into(),
        },
    );
    check(
        "prelogin_response",
        PreloginResponse {
            salt: seq(0x00),
            memory_kib: 65536,
            iterations: 3,
            parallelism: 4,
        },
    );
    check(
        "login_request",
        LoginRequest {
            username: "bob".into(),
            password_auth_key: seq(0x60),
            device_name: "desktop".into(),
        },
    );
    check(
        "login_response",
        LoginResponse {
            device_id: DeviceId::from_bytes(seq(0x21)),
            device_token: "Zx8q2w0e4r6t8y0u2i4o6p8a0s2d4f6g8h0j2k4l6m8".into(),
            bundle: vec![0xa7, 0x61, 0x76, 0x01],
            bundle_rev: 1,
        },
    );
    check(
        "recover_request",
        RecoverRequest {
            username: "bob".into(),
            recovery_auth_key: seq(0x80),
            new_bundle: vec![0xa7, 0x61, 0x76, 0x01],
            new_password_auth_key: seq(0x90),
            device_name: "new laptop".into(),
        },
    );
    check(
        "recover_bundle_request",
        RecoverBundleRequest {
            username: "bob".into(),
            recovery_auth_key: seq(0x80),
        },
    );
    check(
        "recover_bundle_response",
        RecoverBundleResponse {
            bundle: vec![0xa7, 0x61, 0x76, 0x01],
            bundle_rev: 2,
        },
    );
    check(
        "account",
        AccountResponse {
            username: "bob".into(),
            user_id: UserId::from_bytes(seq(0x01)),
            bundle: vec![0xa7, 0x61, 0x76, 0x01],
            bundle_rev: 2,
            usage_bytes: 123_456,
            quota_bytes: Some(10 * 1024 * 1024 * 1024),
            mounts: vec![Mount {
                namespace_id: ns(),
                path: "/".into(),
            }],
        },
    );
    check(
        "password_change_request",
        PasswordChangeRequest {
            current_password_auth_key: seq(0x60),
            bundle_rev: 1,
            new_bundle: vec![0xa7, 0x61, 0x76, 0x01],
            new_password_auth_key: seq(0x90),
        },
    );
    check(
        "recovery_key_change_request",
        RecoveryKeyChangeRequest {
            current_password_auth_key: seq(0x60),
            bundle_rev: 2,
            new_bundle: vec![0xa7, 0x61, 0x76, 0x01],
            new_recovery_auth_key: seq(0xa0),
        },
    );
    check("bundle_updated", BundleUpdated { bundle_rev: 3 });
    check(
        "devices",
        DevicesResponse {
            devices: vec![DeviceInfo {
                device_id: DeviceId::from_bytes(seq(0x20)),
                name: "laptop".into(),
                created_at: 1_727_000_000,
                last_seen_at: 1_727_003_600,
                current: true,
            }],
        },
    );
    // Without a version, as the home server and older Workers answer: no `version` field.
    check(
        "health",
        HealthResponse {
            status: "ok".into(),
            version: None,
        },
    );
    check(
        "health_with_version",
        HealthResponse {
            status: "ok".into(),
            version: Some("8c57aad".into()),
        },
    );
}

#[test]
fn chunk_samples() {
    check(
        "missing_request",
        MissingChunksRequest {
            ids: vec![
                ChunkId::from_bytes(seq(0x50)),
                ChunkId::from_bytes(seq(0x70)),
            ],
        },
    );
    check(
        "missing_response",
        MissingChunksResponse {
            missing: vec![ChunkId::from_bytes(seq(0x70))],
        },
    );
}

#[test]
fn sync_samples() {
    check(
        "changes",
        ChangesResponse {
            entries: vec![entry_state(false), entry_state(true)],
            cursor: 1043,
            more: false,
        },
    );
    check(
        "revisions",
        RevisionsResponse {
            revisions: vec![
                RevisionState {
                    entry_id: EntryId::from_bytes(seq(0x30)),
                    rev: 2,
                    seq: 1042,
                    parent_id: EntryId::ROOT,
                    kind: EntryKind::File,
                    name_tag: NameTag::from_bytes(seq(0x40)),
                    deleted: false,
                    encrypted_metadata: vec![1, 2, 3, 4],
                    chunks: vec![ChunkRef {
                        id: ChunkId::from_bytes(seq(0x50)),
                        len: 2_097_210,
                    }],
                    created_at: 1_790_738_640,
                    device_id: Some(DeviceId::from_bytes(seq(0x60))),
                },
                RevisionState {
                    entry_id: EntryId::from_bytes(seq(0x30)),
                    rev: 3,
                    seq: 1043,
                    parent_id: EntryId::ROOT,
                    kind: EntryKind::File,
                    name_tag: NameTag::from_bytes(seq(0x40)),
                    deleted: true,
                    encrypted_metadata: vec![],
                    chunks: vec![],
                    created_at: 1_790_738_700,
                    device_id: None,
                },
            ],
            cursor: 1043,
            more: false,
        },
    );
    check(
        "commit_request",
        CommitRequest {
            ops: vec![
                Op::Create {
                    entry_id: EntryId::from_bytes(seq(0x31)),
                    parent_id: EntryId::ROOT,
                    kind: EntryKind::Dir,
                    name_tag: NameTag::from_bytes(seq(0x41)),
                    encrypted_metadata: vec![5, 6, 7],
                    chunks: vec![],
                },
                Op::Update {
                    entry_id: EntryId::from_bytes(seq(0x30)),
                    base_rev: 2,
                    kind: EntryKind::File,
                    encrypted_metadata: vec![8, 9],
                    chunks: vec![ChunkRef {
                        id: ChunkId::from_bytes(seq(0x50)),
                        len: 2_097_210,
                    }],
                },
                Op::Move {
                    entry_id: EntryId::from_bytes(seq(0x32)),
                    base_rev: 5,
                    kind: EntryKind::File,
                    parent_id: EntryId::from_bytes(seq(0x31)),
                    name_tag: NameTag::from_bytes(seq(0x42)),
                    encrypted_metadata: vec![10],
                },
                Op::Delete {
                    entry_id: EntryId::from_bytes(seq(0x33)),
                    base_rev: 1,
                },
            ],
        },
    );
    check(
        "commit_response",
        CommitResponse {
            results: vec![
                OpResult::Ok { rev: 1, seq: 1044 },
                OpResult::Conflict {
                    code: ConflictCode::Stale,
                    current: Some(entry_state(false)),
                },
            ],
        },
    );
    let mut cursors = BTreeMap::new();
    cursors.insert(ns(), 1043);
    check(
        "wait_request",
        WaitRequest {
            cursors,
            timeout_s: Some(50),
        },
    );
    check(
        "wait_response",
        WaitResponse {
            changed: vec![ns()],
        },
    );
}

#[test]
fn codes_have_stable_strings() {
    for code in ErrorCode::ALL {
        assert_eq!(serde_json::to_value(code).unwrap(), code.as_str());
    }
    for code in ConflictCode::ALL {
        assert_eq!(serde_json::to_value(code).unwrap(), code.as_str());
    }
    let statuses: Vec<u16> = ErrorCode::ALL.iter().map(|c| c.http_status()).collect();
    assert_eq!(statuses, [400, 401, 403, 404, 409, 413, 429, 507, 500, 503]);
    assert_eq!(ConflictCode::ALL.len(), 12);
}

#[test]
fn malformed_values_are_rejected() {
    // Wrong hex length, bad base64, a wrong-size key and an unknown kind.
    let bad =
        [r#"{"username":"b","user_id":"0102","namespace_id":"101112131415161718191a1b1c1d1e1f"}"#];
    for json in bad {
        assert!(serde_json::from_str::<InviteInfo>(json).is_err());
    }
    assert!(
        serde_json::from_str::<PreloginResponse>(
            r#"{"salt":"!!!","memory_kib":1,"iterations":1,"parallelism":1}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<PreloginResponse>(
            r#"{"salt":"AAEC","memory_kib":1,"iterations":1,"parallelism":1}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<Op>(
            r#"{"op":"delete","entry_id":"303132333435363738393a3b3c3d3e3f","base_rev":"x"}"#
        )
        .is_err()
    );
    let mut state = serde_json::to_value(entry_state(false)).unwrap();
    state["kind"] = "symlink".into();
    assert!(serde_json::from_value::<EntryState>(state).is_err());
}

#[test]
fn secrets_stay_out_of_debug_output() {
    let request = LoginRequest {
        username: "bob".into(),
        password_auth_key: [0x5a; 32],
        device_name: "laptop".into(),
    };
    assert_eq!(format!("{request:?}"), "LoginRequest { <redacted> }");

    // The export and the accounts import hold the server secret.
    let accounts = klenba_protocol::export::AccountsExport {
        users: vec![],
        invites: vec![],
        devices: vec![],
        owners: vec![],
        mounts: vec![],
    };
    let import = klenba_protocol::export::AccountsImport {
        secret: [0x5a; 32],
        accounts: accounts.clone(),
    };
    assert_eq!(format!("{import:?}"), "AccountsImport { <redacted> }");
    let export = klenba_protocol::export::Export {
        version: klenba_protocol::export::EXPORT_VERSION,
        exported_at: 0,
        secret: [0x5a; 32],
        accounts,
        namespaces: vec![],
    };
    assert_eq!(format!("{export:?}"), "Export { <redacted> }");
}

#[test]
fn entry_state_converts_to_the_core_type_and_back() {
    let state = entry_state(false);
    let entry = state.clone().into_entry(ns());
    assert_eq!(entry.current.kind, EntryKind::File);
    assert_eq!(EntryState::from(&entry), state);
}
