//! A server that rolls the key bundle back (the `key-hierarchy` spec): once a computer has
//! unlocked a generation, it refuses an older one, so a password or recovery-key change
//! cannot be quietly undone.

mod common;

use common::{Computer, PASSWORD};
use klenba_client::prompt::ScriptedPrompt;
use klenba_client::{account, config};
use klenba_server::store::{AccountStore, AccountTx};
use klenba_server::testing::TestServer;

#[tokio::test]
async fn a_rolled_back_key_bundle_is_refused() {
    let server = TestServer::start().await;
    let laptop = Computer::new("laptop");
    laptop.sign_up(&server, "alice").await;
    laptop.synced().await;
    let signed_in = config::load(&laptop.paths).unwrap().unwrap();
    assert_eq!(signed_in.bundle_generation, 1, "a new account's bundle");

    // The bundle the server holds now.
    let (first, first_rev) = {
        let mut tx = server.state.store.write_accounts().await.unwrap();
        let user = tx.user(signed_in.user_id).await.unwrap().unwrap();
        (user.bundle, user.bundle_rev)
    };

    // A new password: generation 2, which the laptop remembers.
    let mut prompt = ScriptedPrompt::new(|label, _| {
        Some(if label.starts_with("Current") {
            PASSWORD.into()
        } else {
            "lantern quarry velvet thimble".into()
        })
    });
    account::change_password(&laptop.paths, &mut prompt, laptop.store())
        .await
        .unwrap();
    let changed = config::load(&laptop.paths).unwrap().unwrap();
    assert_eq!(changed.bundle_generation, 2);
    laptop.synced().await;

    // The server serves the first bundle again.
    let mut tx = server.state.store.write_accounts().await.unwrap();
    tx.update_bundle(signed_in.user_id, &first, first_rev + 2, None, None)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);

    let refused = laptop.sync().await.unwrap_err();
    assert!(
        refused.to_string().contains("older key bundle"),
        "{refused}"
    );
}
