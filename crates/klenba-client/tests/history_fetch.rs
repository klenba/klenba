//! Fetching the revision feed into this computer's copy of the history.

mod common;

use common::Computer;
use klenba_client::api::Client;
use klenba_client::history::fetch::{SERVER_TOO_OLD, fetch, page};
use klenba_client::history::model::Body;
use klenba_client::prompt::ScriptedPrompt;
use klenba_client::sync::state::{State, state_path};
use klenba_client::{ErrorKind, account};
use klenba_core::metadata::{EntryKind, EntryMetadata};
use klenba_core::naming::name_tag;
use klenba_core::{EntryId, NamespaceId};
use klenba_protocol::{Op, OpResult};
use klenba_server::testing::TestServer;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn the_history_is_kept_decrypted_and_fetched_once() {
    let server = TestServer::start().await;
    let laptop = Computer::new("laptop");
    laptop.sign_up(&server, "bob").await;
    let (session, keys) = laptop.namespace_keys().await;
    let ns = session.config.namespace_id;
    let (photos, file, bad) = (EntryId::random(), EntryId::random(), EntryId::random());
    let meta = |m: EntryMetadata, id, rev| m.encrypt(&keys, id, rev).unwrap();
    let ops = vec![
        Op::Create {
            entry_id: photos,
            parent_id: EntryId::ROOT,
            kind: EntryKind::Dir,
            name_tag: name_tag(&keys, EntryId::ROOT, "Photos"),
            encrypted_metadata: meta(EntryMetadata::dir("Photos", 1), photos, 1),
            chunks: vec![],
        },
        Op::Create {
            entry_id: file,
            parent_id: photos,
            kind: EntryKind::File,
            name_tag: name_tag(&keys, photos, "a.txt"),
            encrypted_metadata: meta(EntryMetadata::file("a.txt", 0, 5, false), file, 1),
            chunks: vec![],
        },
        Op::Update {
            entry_id: file,
            base_rev: 1,
            kind: EntryKind::File,
            encrypted_metadata: meta(EntryMetadata::file("a.txt", 0, 6, true), file, 2),
            chunks: vec![],
        },
        Op::Delete {
            entry_id: file,
            base_rev: 2,
        },
        Op::Create {
            entry_id: bad,
            parent_id: EntryId::ROOT,
            kind: EntryKind::Dir,
            name_tag: name_tag(&keys, EntryId::ROOT, "Tampered"),
            encrypted_metadata: vec![0x01; 80],
            chunks: vec![],
        },
    ];
    let results = session.client.commit(ns, ops).await.unwrap();
    assert!(results.iter().all(|r| matches!(r, OpResult::Ok { .. })));

    let state = State::open(&state_path(&laptop.paths)).await.unwrap();
    fetch(&session.client, ns, &keys, &state).await.unwrap();
    let history = state.history().await.unwrap();
    assert_eq!(
        history
            .iter()
            .map(|r| (r.seq, r.id, r.rev))
            .collect::<Vec<_>>(),
        vec![
            (1, photos, 1),
            (2, file, 1),
            (3, file, 2),
            (4, file, 3),
            (5, bad, 1)
        ]
    );
    let name = |i: usize| match &history[i].body {
        Body::Live { name, .. } => name.clone(),
        other => panic!("not live: {other:?}"),
    };
    assert_eq!(
        (name(0), name(1), name(2)),
        ("Photos".into(), "a.txt".into(), "a.txt".into())
    );
    let Body::Live {
        mtime_ns, content, ..
    } = &history[2].body
    else {
        unreachable!()
    };
    let content = content.as_ref().unwrap();
    assert_eq!((*mtime_ns, content.size, content.exec), (6, 0, true));
    assert_eq!(
        (&history[3].body, history[3].parent),
        (&Body::Deleted, photos)
    );
    assert_eq!(history[4].body, Body::Unreadable);
    assert!(
        history
            .iter()
            .all(|r| r.device == Some(session.config.device_id) && r.saved_at > 0)
    );
    assert_eq!(state.history_cursor().await.unwrap(), 5);

    // Only what is new comes next time.
    let more = EntryId::random();
    session
        .client
        .commit(
            ns,
            vec![Op::Create {
                entry_id: more,
                parent_id: EntryId::ROOT,
                kind: EntryKind::Dir,
                name_tag: name_tag(&keys, EntryId::ROOT, "More"),
                encrypted_metadata: meta(EntryMetadata::dir("More", 1), more, 1),
                chunks: vec![],
            }],
        )
        .await
        .unwrap();
    fetch(&session.client, ns, &keys, &state).await.unwrap();
    let again = state.history().await.unwrap();
    assert_eq!(again.len(), 6);
    assert_eq!(&again[..5], &history[..]);
    assert_eq!(state.history_cursor().await.unwrap(), 6);
    state.close().await;

    // Signing out removes it with the rest of the sync state.
    let mut quiet = ScriptedPrompt::new(|_: &str, _: &[String]| None);
    account::logout(&laptop.paths, &mut quiet, laptop.store(), false)
        .await
        .unwrap();
    assert!(!state_path(&laptop.paths).exists());
}

#[tokio::test]
async fn an_old_server_needs_updating() {
    // A server without the revision feed: every request gets 404.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                match socket.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => request.extend_from_slice(&buf[..n]),
                }
            }
            let _ = socket
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                )
                .await;
        }
    });

    let client = Client::new(format!("http://127.0.0.1:{port}")).unwrap();
    let err = page(&client, NamespaceId::random(), 0).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Server);
    assert_eq!(err.to_string(), SERVER_TOO_OLD);
}
