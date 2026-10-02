//! Logout after a sync stopped part way (the `client-account` spec, "Logout"): what the
//! sync had moved aside into `.klenba` goes back into the folder before anything is
//! removed, or logout refuses and changes nothing.

mod common;

use common::Computer;
use klenba_client::account;
use klenba_client::config;
use klenba_client::prompt::ScriptedPrompt;
use klenba_client::sync::parked;
use klenba_client::sync::run::Options;
use klenba_server::testing::TestServer;

/// Two computers on one account. The laptop moved `c.txt` to `docs/c2.txt`, and the
/// desktop's sync stopped right after its first action: moving `c.txt` aside, before
/// putting it in its new place. So the desktop's `c.txt` is in its `.klenba`.
async fn parked_on_the_desktop() -> (TestServer, Computer, Computer) {
    let server = TestServer::start().await;
    let laptop = Computer::new("laptop");
    let desktop = Computer::new("desktop");
    laptop.sign_up(&server, "alice").await;
    desktop.log_in(&server, "alice").await;
    laptop.write("c.txt", "c");
    laptop.synced().await;
    desktop.synced().await;
    laptop.mkdir("docs");
    laptop.rename("c.txt", "docs/c2.txt");
    laptop.synced().await;

    let stop = Options {
        stop_after: Some(1),
        ..Default::default()
    };
    desktop.sync_with(&stop).await.unwrap_err();
    assert_eq!(
        parked(&desktop.folder).len(),
        1,
        "the file is moved aside: {:?}",
        desktop.tree()
    );
    assert!(!desktop.path("c.txt").exists());
    (server, laptop, desktop)
}

/// Where the file is now, by its content, in the folder alone.
fn the_file(computer: &Computer) -> Vec<String> {
    computer
        .tree()
        .into_iter()
        .filter(|(_, content)| content.as_deref() == Some("c"))
        .map(|(path, _)| path)
        .collect()
}

#[tokio::test]
async fn logout_puts_back_what_a_stopped_sync_moved_aside() {
    let (_server, _laptop, desktop) = parked_on_the_desktop().await;
    let mut quiet = ScriptedPrompt::new(|_, _| None);
    account::logout(&desktop.paths, &mut quiet, desktop.store(), false)
        .await
        .unwrap();
    assert_eq!(
        the_file(&desktop).len(),
        1,
        "back in the folder: {:?}",
        desktop.tree()
    );
    assert!(!desktop.folder.join(".klenba").exists());
    assert!(
        config::load(&desktop.paths).unwrap().is_none(),
        "signed out"
    );
}

#[tokio::test]
async fn so_does_a_forced_logout_without_the_server() {
    let (mut server, _laptop, desktop) = parked_on_the_desktop().await;
    server.stop().await;
    let mut quiet = ScriptedPrompt::new(|_, _| None);
    account::logout(&desktop.paths, &mut quiet, desktop.store(), true)
        .await
        .unwrap();
    assert_eq!(
        the_file(&desktop).len(),
        1,
        "back in the folder: {:?}",
        desktop.tree()
    );
    assert!(!desktop.folder.join(".klenba").exists());
}

#[tokio::test]
async fn logout_refuses_when_a_moved_file_cannot_go_back() {
    let (_server, _laptop, desktop) = parked_on_the_desktop().await;
    // Both of its places are taken now.
    desktop.write("c.txt", "another c");
    desktop.write("docs/c2.txt", "another c2");
    let mut quiet = ScriptedPrompt::new(|_, _| None);
    for force in [false, true] {
        let refused = account::logout(&desktop.paths, &mut quiet, desktop.store(), force)
            .await
            .unwrap_err();
        assert_eq!(refused.kind, klenba_client::ErrorKind::Folder, "{refused}");
        let stashed = parked(&desktop.folder);
        assert_eq!(stashed.len(), 1, "still moved aside");
        assert!(
            refused
                .to_string()
                .contains(&stashed[0].display().to_string()),
            "it says where: {refused}"
        );
        assert!(
            config::load(&desktop.paths).unwrap().is_some(),
            "still signed in"
        );
        let account = config::load(&desktop.paths)
            .unwrap()
            .unwrap()
            .keychain_account();
        assert!(
            desktop.store().load(&account).unwrap().is_some(),
            "keys kept"
        );
    }
}
