//! Signed-up computers against a real test server, for the sync tests.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use klenba_client::account::{self, Storage};
use klenba_client::config::{KeyStorage, Paths};
use klenba_client::keystore::{KeyStore, MemoryKeyStore};
use klenba_client::prompt::ScriptedPrompt;
use klenba_client::sync::run::{Options, Report};
use klenba_core::keys::{KeyBundle, NamespaceKeys};
use klenba_server::testing::TestServer;

pub const PASSWORD: &str = "plinth marmot cider oboe";

/// One computer: its own config and data directory, key store and synced folder.
pub struct Computer {
    pub name: String,
    pub paths: Paths,
    pub store: MemoryKeyStore,
    pub folder: PathBuf,
    _dir: tempfile::TempDir,
}

impl Computer {
    pub fn new(name: &str) -> Computer {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        Computer {
            name: name.to_owned(),
            paths: Paths {
                config_dir: home.clone(),
                data_dir: home,
            },
            store: MemoryKeyStore::default(),
            folder: dir.path().join("Klenba"),
            _dir: dir,
        }
    }

    pub fn store(&self) -> Arc<dyn KeyStore> {
        Arc::new(self.store.clone())
    }

    fn storage(&self) -> Storage {
        Storage {
            store: self.store(),
            kind: KeyStorage::Keychain,
        }
    }

    /// Answers every password prompt with PASSWORD and every word check correctly.
    fn person() -> ScriptedPrompt<impl FnMut(&str, &[String]) -> Option<String>> {
        ScriptedPrompt::new(|label: &str, said: &[String]| {
            if let Some(n) = label
                .strip_prefix("Word ")
                .and_then(|l| l.trim_end_matches(": ").parse::<usize>().ok())
            {
                let words = shown_words(said);
                return Some(words[n - 1].clone());
            }
            Some(PASSWORD.to_owned())
        })
    }

    pub async fn sign_up(&self, server: &TestServer, username: &str) {
        let code = server.invite(username).await;
        account::signup(
            &self.paths,
            &mut Self::person(),
            &self.storage(),
            &server.url,
            Some(&code),
            &self.name,
        )
        .await
        .unwrap();
        self.choose_folder().await;
    }

    pub async fn log_in(&self, server: &TestServer, username: &str) {
        account::login(
            &self.paths,
            &mut Self::person(),
            &self.storage(),
            &server.url,
            username,
            &self.name,
        )
        .await
        .unwrap();
        self.choose_folder().await;
    }

    async fn choose_folder(&self) {
        klenba_client::sync::folder::set_folder(&self.paths, &self.folder)
            .await
            .unwrap();
    }

    /// Syncs this computer once, as a script would (nobody at a terminal).
    pub async fn sync(&self) -> klenba_client::Result<Report> {
        self.sync_with(&Options::default()).await
    }

    pub async fn sync_with(&self, options: &Options) -> klenba_client::Result<Report> {
        let mut prompt = ScriptedPrompt::new(|_: &str, _: &[String]| None);
        klenba_client::sync::run::sync(&self.paths, self.store(), options, &mut prompt).await
    }

    /// Syncs and expects it to work with nothing left out.
    pub async fn synced(&self) -> Report {
        let report = self
            .sync()
            .await
            .unwrap_or_else(|e| panic!("{}: sync failed: {e}", self.name));
        assert!(!report.failed(), "{}: {:?}", self.name, report.lines(false));
        report
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.folder.join(relative)
    }

    pub fn write(&self, relative: &str, content: &str) {
        let path = self.path(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    pub fn read(&self, relative: &str) -> String {
        std::fs::read_to_string(self.path(relative)).unwrap()
    }

    pub fn mkdir(&self, relative: &str) {
        std::fs::create_dir_all(self.path(relative)).unwrap();
    }

    pub fn remove(&self, relative: &str) {
        let path = self.path(relative);
        if path.is_dir() {
            std::fs::remove_dir_all(path).unwrap();
        } else {
            std::fs::remove_file(path).unwrap();
        }
    }

    pub fn rename(&self, from: &str, to: &str) {
        std::fs::rename(self.path(from), self.path(to)).unwrap();
    }

    /// Everything in the folder but `.klenba`: path to content, `None` for folders.
    pub fn tree(&self) -> BTreeMap<String, Option<String>> {
        let mut tree = BTreeMap::new();
        walk(&self.folder, "", &mut tree);
        tree
    }

    /// The account's namespace keys, as the sync engine gets them.
    pub async fn namespace_keys(&self) -> (klenba_client::account::Session, NamespaceKeys) {
        let session = account::session(&self.paths, self.store()).await.unwrap();
        let account = session.client.account().await.unwrap();
        let bundle = KeyBundle::decode(&account.bundle).unwrap();
        let master = session.secrets.master_key();
        let keys = bundle
            .namespace_key(&master, session.config.namespace_id)
            .unwrap()
            .subkeys();
        (session, keys)
    }
}

fn walk(dir: &Path, prefix: &str, tree: &mut BTreeMap<String, Option<String>>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if prefix.is_empty() && name == ".klenba" {
            continue;
        }
        let path = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if entry.file_type().unwrap().is_dir() {
            tree.insert(path.clone(), None);
            walk(&entry.path(), &path, tree);
        } else {
            tree.insert(
                path,
                Some(std::fs::read_to_string(entry.path()).unwrap_or_default()),
            );
        }
    }
}

/// Builds a tree for comparing with [`Computer::tree`]: `"dir/"` is a folder.
pub fn tree(entries: &[(&str, &str)]) -> BTreeMap<String, Option<String>> {
    entries
        .iter()
        .map(|(path, content)| match path.strip_suffix('/') {
            Some(folder) => (folder.to_owned(), None),
            None => ((*path).to_owned(), Some((*content).to_owned())),
        })
        .collect()
}

/// The recovery words from the most recent grid shown.
fn shown_words(said: &[String]) -> Vec<String> {
    let mut words = vec![String::new(); 24];
    for line in said.iter().flat_map(|t| t.lines()) {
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
