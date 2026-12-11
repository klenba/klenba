//! The `klenba` binary itself: every account command, driven over standard input the
//! way a script or a person would, against a real server. Each "computer" is its own
//! `KLENBA_HOME`, with `--key-file` since CI machines have no keyring.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use klenba_server::testing::{START, TestServer};

const STRONG: &str = "plinth marmot cider oboe";
const STRONGER: &str = "gravel tulip ferment quasar";

struct Finished {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

/// Runs `klenba` and answers each prompt as it appears. `answer` gets the prompt and
/// everything printed so far.
fn klenba(home: &Path, args: &[&str], mut answer: impl FnMut(&str, &str) -> String) -> Finished {
    let mut child = Command::new(env!("CARGO_BIN_EXE_klenba"))
        .args(args)
        .env("KLENBA_HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = Arc::new(Mutex::new(String::new()));
    let reader = {
        let (stdout, mut pipe) = (stdout.clone(), child.stdout.take().unwrap());
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = pipe.read(&mut buf) {
                if n == 0 {
                    break;
                }
                stdout
                    .lock()
                    .unwrap()
                    .push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        })
    };
    let mut stdin = child.stdin.take().unwrap();
    let mut answered_up_to = 0;
    let deadline = Instant::now() + Duration::from_secs(120);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "klenba {args:?} did not finish:\n{}",
            stdout.lock().unwrap()
        );
        let text = stdout.lock().unwrap().clone();
        if text.len() > answered_up_to && text.ends_with(": ") {
            let prompt = text.rsplit('\n').next().unwrap().to_owned();
            let reply = answer(&prompt, &text);
            let _ = writeln!(stdin, "{reply}");
            answered_up_to = text.len();
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    reader.join().unwrap();
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    let stdout = stdout.lock().unwrap().clone();
    Finished {
        status,
        stdout,
        stderr,
    }
}

/// The words of the most recent recovery-key grid printed.
fn shown_words(output: &str) -> Vec<String> {
    let mut words = vec![String::new(); 24];
    for line in output.lines() {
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

/// Answers like a person with this password who wrote the words down.
fn person(password: &'static str, recovery: Option<String>) -> impl FnMut(&str, &str) -> String {
    move |prompt, output| {
        if let Some(n) = prompt
            .strip_prefix("Word ")
            .and_then(|p| p.trim_end_matches(": ").parse::<usize>().ok())
        {
            return shown_words(output)[n - 1].clone();
        }
        if prompt.starts_with("Recovery key") {
            return recovery.clone().expect("a recovery key to type");
        }
        password.to_owned()
    }
}

fn nothing(_: &str, _: &str) -> String {
    String::new()
}

fn device_id(home: &Path) -> String {
    let config = std::fs::read_to_string(home.join("config.toml")).unwrap();
    config
        .lines()
        .find_map(|l| l.strip_prefix("device_id = \""))
        .unwrap()
        .trim_end_matches('"')
        .to_owned()
}

#[test]
fn help_lists_every_command_and_failures_are_one_line() {
    let home = tempfile::tempdir().unwrap();
    let help = klenba(home.path(), &["--help"], nothing);
    assert!(help.status.success());
    for command in [
        "signup",
        "login",
        "recover",
        "logout",
        "password",
        "recovery-key",
        "devices",
        "status",
        "folder",
        "sync",
        "start",
        "stop",
        "daemon",
        "history",
        "restore",
    ] {
        assert!(
            help.stdout.contains(&format!("  {command} ")),
            "{command} missing from:\n{}",
            help.stdout
        );
    }
    let failed = klenba(home.path(), &["status"], nothing);
    assert_eq!(failed.status.code(), Some(4), "not signed in");
    assert_eq!(failed.stderr.lines().count(), 1, "{}", failed.stderr);
    assert!(failed.stderr.starts_with("klenba: not signed in"));
}

/// The commit the build script records for this checkout: abbreviated, `-dirty` when
/// tracked files differ from it, `unknown` without git.
fn this_commit() -> String {
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            // The root, as the build script: with GIT_DIR set and no work tree, as in a git
            // hook of a linked worktree, git takes this directory for the work tree.
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
            .args(args)
            .output()
            .ok()
    };
    let Some(head) = git(&["rev-parse", "--short", "HEAD"]).filter(|o| o.status.success()) else {
        return "unknown".into();
    };
    let commit = String::from_utf8(head.stdout).unwrap().trim().to_owned();
    match git(&["diff", "--quiet", "HEAD", "--"]).and_then(|o| o.status.code()) {
        Some(0) => commit,
        Some(1) => format!("{commit}-dirty"),
        _ => "unknown".into(),
    }
}

#[test]
fn version_names_the_commit() {
    let home = tempfile::tempdir().unwrap();
    let version = klenba(home.path(), &["--version"], nothing);
    assert!(version.status.success());
    assert_eq!(
        version.stdout.trim(),
        format!("klenba {} ({})", env!("CARGO_PKG_VERSION"), this_commit())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_whole_account_journey_through_the_binary() {
    let server = TestServer::start().await;
    let code = server.invite("bob").await;
    let url = server.url.clone();
    // Three computers; the directories live until the end of the test.
    let homes = [(); 3].map(|_| tempfile::tempdir().unwrap());
    let [laptop, desktop, spare] = [0, 1, 2].map(|i| homes[i].path().to_owned());

    tokio::task::spawn_blocking(move || {
        // Sign up on the laptop.
        let signup = klenba(
            &laptop,
            &[
                "signup",
                &url,
                &code,
                "--key-file",
                "--device-name",
                "laptop",
            ],
            person(STRONG, None),
        );
        assert!(
            signup.status.success(),
            "{}{}",
            signup.stdout,
            signup.stderr
        );
        assert!(
            signup
                .stdout
                .contains("Warning: your device keys will be kept in a file")
        );
        assert!(signup.stdout.contains("Write these 24 words down"));
        assert!(signup.stdout.contains("Signed in as bob on this computer."));

        let status = klenba(&laptop, &["status"], nothing);
        assert!(status.status.success(), "{}", status.stderr);
        assert!(
            status
                .stdout
                .contains(&format!("Signed in as bob on {url}"))
                && status.stdout.contains("This computer: laptop")
        );

        // Sign in the desktop; the laptop sees both.
        let login = klenba(
            &desktop,
            &[
                "login",
                &url,
                "bob",
                "--key-file",
                "--device-name",
                "desktop",
            ],
            person(STRONG, None),
        );
        assert!(login.status.success(), "{}", login.stderr);
        let devices = klenba(&laptop, &["devices"], nothing);
        assert_eq!(devices.stdout.lines().count(), 2, "{}", devices.stdout);
        assert!(devices.stdout.contains("desktop") && devices.stdout.contains("(this computer)"));

        // Change the password, then the recovery key.
        let mut current = true;
        let change = klenba(&laptop, &["password"], move |prompt, _| {
            if prompt.starts_with("Current") && std::mem::take(&mut current) {
                STRONG.into()
            } else {
                STRONGER.into()
            }
        });
        assert!(change.status.success(), "{}", change.stderr);
        assert!(change.stdout.contains("Password changed."));
        let rekey = klenba(&laptop, &["recovery-key"], person(STRONGER, None));
        assert!(rekey.status.success(), "{}", rekey.stderr);
        let new_words = shown_words(&rekey.stdout).join(" ");

        // Recover on a spare computer with the new words.
        let recover = klenba(
            &spare,
            &[
                "recover",
                &url,
                "bob",
                "--key-file",
                "--device-name",
                "spare",
            ],
            person(STRONG, Some(new_words)),
        );
        assert!(
            recover.status.success(),
            "{}{}",
            recover.stdout,
            recover.stderr
        );
        assert!(
            recover
                .stdout
                .contains("Your other devices are still signed in")
        );

        // Revoke the desktop from the laptop; the desktop is signed out.
        let desktop_id = device_id(&desktop);
        let revoke = klenba(&laptop, &["devices", "revoke", &desktop_id[..8]], nothing);
        assert!(revoke.status.success(), "{}", revoke.stderr);
        let gone = klenba(&desktop, &["status"], nothing);
        assert!(!gone.status.success());

        // Sign the laptop out: nothing left behind.
        let logout = klenba(&laptop, &["logout"], nothing);
        assert!(logout.status.success(), "{}", logout.stderr);
        assert!(!laptop.join("config.toml").exists() && !laptop.join("key").exists());
    })
    .await
    .unwrap();
    drop(server);
}

/// Every file in a folder but `.klenba`, with its content.
fn files(folder: &Path) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.file_name().unwrap() == ".klenba" {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else {
                let name = path
                    .strip_prefix(folder)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                found.push((name, std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    found.sort();
    found
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn syncing_two_computers_through_the_binary() {
    let server = TestServer::start().await;
    let code = server.invite("carol").await;
    let url = server.url.clone();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();

    tokio::task::spawn_blocking(move || {
        let (laptop, desktop) = (root.join("laptop"), root.join("desktop"));
        let (laptop_files, desktop_files) = (root.join("laptop-files"), root.join("desktop-files"));
        let signup = klenba(
            &laptop,
            &[
                "signup",
                &url,
                &code,
                "--key-file",
                "--device-name",
                "laptop",
            ],
            person(STRONG, None),
        );
        assert!(signup.status.success(), "{}", signup.stderr);
        let login = klenba(
            &desktop,
            &[
                "login",
                &url,
                "carol",
                "--key-file",
                "--device-name",
                "desktop",
            ],
            person(STRONG, None),
        );
        assert!(login.status.success(), "{}", login.stderr);

        // Choosing the folders.
        let default = klenba(&laptop, &["folder"], nothing);
        assert!(
            default.status.success() && default.stdout.trim_end().ends_with("Klenba"),
            "{}",
            default.stdout
        );
        for (home, folder) in [(&laptop, &laptop_files), (&desktop, &desktop_files)] {
            let chosen = klenba(home, &["folder", folder.to_str().unwrap()], nothing);
            assert!(chosen.status.success(), "{}", chosen.stderr);
            assert!(chosen.stdout.contains("This computer will sync"));
        }

        // A round trip.
        std::fs::create_dir_all(laptop_files.join("docs")).unwrap();
        std::fs::write(laptop_files.join("docs/plan.txt"), "the plan").unwrap();
        for i in 0..30 {
            std::fs::write(laptop_files.join(format!("n{i:02}.txt")), "note").unwrap();
        }
        let up = klenba(&laptop, &["sync"], nothing);
        assert!(up.status.success(), "{}", up.stderr);
        assert!(up.stdout.contains("Synced: 31 uploaded."), "{}", up.stdout);
        let down = klenba(&desktop, &["sync"], nothing);
        assert!(down.status.success(), "{}", down.stderr);
        assert!(
            down.stdout.contains("Synced: 31 downloaded."),
            "{}",
            down.stdout
        );
        assert_eq!(files(&desktop_files), files(&laptop_files));
        let idle = klenba(&desktop, &["sync"], nothing);
        assert_eq!(idle.stdout.trim(), "Everything is up to date.");

        // The folder cannot move now.
        let moved = klenba(
            &desktop,
            &["folder", root.join("elsewhere").to_str().unwrap()],
            nothing,
        );
        assert!(!moved.status.success());
        assert!(
            moved
                .stderr
                .contains("cannot be changed after the first sync"),
            "{}",
            moved.stderr
        );

        // A conflict.
        std::fs::write(laptop_files.join("docs/plan.txt"), "the laptop's plan").unwrap();
        assert!(klenba(&laptop, &["sync"], nothing).status.success());
        std::fs::write(desktop_files.join("docs/plan.txt"), "the desktop's plan").unwrap();
        let conflict = klenba(&desktop, &["sync"], nothing);
        assert!(conflict.status.success(), "{}", conflict.stderr);
        assert!(
            conflict
                .stdout
                .contains("Conflicted copy: docs/plan (conflicted copy, desktop "),
            "{}",
            conflict.stdout
        );

        // Many deletions: refused in a script, done with --allow-deletes.
        for i in 0..30 {
            std::fs::remove_file(laptop_files.join(format!("n{i:02}.txt"))).unwrap();
        }
        let refused = klenba(&laptop, &["sync"], nothing);
        assert!(!refused.status.success());
        assert!(
            refused.stderr.contains("--allow-deletes"),
            "{}",
            refused.stderr
        );
        let allowed = klenba(&laptop, &["sync", "--allow-deletes"], nothing);
        assert!(allowed.status.success(), "{}", allowed.stderr);
        let refused = klenba(&desktop, &["sync"], nothing);
        assert!(
            !refused.status.success() && refused.stderr.contains("would delete 30"),
            "{}",
            refused.stderr
        );
        assert!(desktop_files.join("n00.txt").exists());
        assert!(
            klenba(&desktop, &["sync", "--allow-deletes"], nothing)
                .status
                .success()
        );
        assert!(!desktop_files.join("n00.txt").exists());

        // Something skipped for an error: reported, exit non-zero.
        std::fs::write(desktop_files.join("what?.txt"), "?").unwrap();
        let skipped = klenba(&desktop, &["sync"], nothing);
        assert!(!skipped.status.success());
        assert!(
            skipped.stdout.contains("what?.txt: not synced"),
            "{}",
            skipped.stdout
        );
        std::fs::remove_file(desktop_files.join("what?.txt")).unwrap();

        // A missing folder is refused.
        std::fs::rename(&desktop_files, root.join("desktop-files-moved")).unwrap();
        let missing = klenba(&desktop, &["sync"], nothing);
        assert!(!missing.status.success());
        assert!(missing.stderr.contains("missing"), "{}", missing.stderr);
        assert_eq!(missing.stderr.lines().count(), 1, "{}", missing.stderr);
    })
    .await
    .unwrap();
    drop(server);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_daemon_through_the_binary() {
    let server = TestServer::start().await;
    let code = server.invite("dana").await;
    let url = server.url.clone();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();

    tokio::task::spawn_blocking(move || {
        let (laptop, desktop) = (root.join("laptop"), root.join("desktop"));
        let (laptop_files, desktop_files) = (root.join("laptop-files"), root.join("desktop-files"));
        let signup = klenba(
            &laptop,
            &[
                "signup",
                &url,
                &code,
                "--key-file",
                "--device-name",
                "laptop",
            ],
            person(STRONG, None),
        );
        assert!(signup.status.success(), "{}", signup.stderr);
        let login = klenba(
            &desktop,
            &[
                "login",
                &url,
                "dana",
                "--key-file",
                "--device-name",
                "desktop",
            ],
            person(STRONG, None),
        );
        assert!(login.status.success(), "{}", login.stderr);
        for (home, folder) in [(&laptop, &laptop_files), (&desktop, &desktop_files)] {
            assert!(
                klenba(home, &["folder", folder.to_str().unwrap()], nothing)
                    .status
                    .success()
            );
        }

        // The desktop's daemon, as `klenba start` would run it.
        let log = std::fs::File::create(root.join("daemon.log")).unwrap();
        let mut daemon = Command::new(env!("CARGO_BIN_EXE_klenba"))
            .arg("daemon")
            .env("KLENBA_HOME", &desktop)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap();

        // A change synced from the laptop appears on the desktop, with no command there.
        std::fs::create_dir_all(&laptop_files).unwrap();
        std::fs::write(laptop_files.join("hello.txt"), "from the laptop").unwrap();
        assert!(klenba(&laptop, &["sync"], nothing).status.success());
        let deadline = Instant::now() + Duration::from_secs(20);
        while !desktop_files.join("hello.txt").exists() {
            assert!(
                Instant::now() < deadline,
                "the daemon never synced it:\n{}",
                std::fs::read_to_string(root.join("daemon.log")).unwrap()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(
            std::fs::read_to_string(desktop_files.join("hello.txt")).unwrap(),
            "from the laptop"
        );

        // `klenba status` on the desktop sees it running, and idle once it has settled
        // (on macOS the events for its own download can lead to one more, empty cycle).
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let status = klenba(&desktop, &["status"], nothing);
            if status.stdout.contains("Background sync: idle") {
                break;
            }
            assert!(
                status.stdout.contains("Background sync: syncing"),
                "{}",
                status.stdout
            );
            assert!(
                Instant::now() < deadline,
                "never settled:\n{}",
                status.stdout
            );
            std::thread::sleep(Duration::from_millis(200));
        }

        // A second daemon for the same account refuses.
        let second = klenba(&desktop, &["daemon"], nothing);
        assert!(!second.status.success());
        assert!(
            second.stderr.contains("already running"),
            "{}",
            second.stderr
        );

        // Killed outright, it leaves no lock behind: a new one starts.
        daemon.kill().unwrap();
        daemon.wait().unwrap();
        let status = klenba(&desktop, &["status"], nothing);
        assert!(
            status.stdout.contains("Background sync: not running"),
            "{}",
            status.stdout
        );
        let mut again = Command::new(env!("CARGO_BIN_EXE_klenba"))
            .arg("daemon")
            .env("KLENBA_HOME", &desktop)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert!(
            again.try_wait().unwrap().is_none(),
            "the new daemon keeps running"
        );
        again.kill().unwrap();
        again.wait().unwrap();
    })
    .await
    .unwrap();
    drop(server);
}

/// An update installed under a running daemon: it runs the new program in its own place.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_daemon_switches_to_an_update() {
    use std::os::unix::fs::PermissionsExt;

    let server = TestServer::start().await;
    let code = server.invite("dana").await;
    let url = server.url.clone();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();

    tokio::task::spawn_blocking(move || {
        let (laptop, desktop) = (root.join("laptop"), root.join("desktop"));
        let (laptop_files, desktop_files) = (root.join("laptop-files"), root.join("desktop-files"));
        let signup = klenba(
            &laptop,
            &[
                "signup",
                &url,
                &code,
                "--key-file",
                "--device-name",
                "laptop",
            ],
            person(STRONG, None),
        );
        assert!(signup.status.success(), "{}", signup.stderr);
        let login = klenba(
            &desktop,
            &[
                "login",
                &url,
                "dana",
                "--key-file",
                "--device-name",
                "desktop",
            ],
            person(STRONG, None),
        );
        assert!(login.status.success(), "{}", login.stderr);
        for (home, folder) in [(&laptop, &laptop_files), (&desktop, &desktop_files)] {
            assert!(
                klenba(home, &["folder", folder.to_str().unwrap()], nothing)
                    .status
                    .success()
            );
        }

        // klenba installed in a directory of its own, and its daemon started from there.
        let bin = root.join("bin");
        std::fs::create_dir(&bin).unwrap();
        let installed = bin.join("klenba");
        std::fs::copy(env!("CARGO_BIN_EXE_klenba"), &installed).unwrap();
        let log = std::fs::File::create(root.join("daemon.log")).unwrap();
        let mut daemon = loop {
            let spawned = Command::new(&installed)
                .arg("daemon")
                .env("KLENBA_HOME", &desktop)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(log.try_clone().unwrap())
                .spawn();
            match spawned {
                // Another test's child may hold the copy open for a moment.
                Err(e) if e.raw_os_error() == Some(26) => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                other => break other.unwrap(),
            }
        };
        let daemon_log = || std::fs::read_to_string(root.join("daemon.log")).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while !klenba(&desktop, &["status"], nothing)
            .stdout
            .contains("Background sync: idle")
        {
            assert!(Instant::now() < deadline, "never idle:\n{}", daemon_log());
            std::thread::sleep(Duration::from_millis(100));
        }

        // An update: another version, which notes its process and runs the real klenba.
        let switched = root.join("switched");
        let new = bin.join("klenba.new");
        std::fs::write(
            &new,
            format!(
                "#!/bin/sh\n\
                 if [ \"$1\" = --version ]; then echo 'klenba 9.9.9 (fffffff)'; exit 0; fi\n\
                 echo $$ > '{}'\n\
                 exec '{}' \"$@\"\n",
                switched.display(),
                env!("CARGO_BIN_EXE_klenba")
            ),
        )
        .unwrap();
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(&new, &installed).unwrap();

        let deadline = Instant::now() + Duration::from_secs(15);
        while !switched.exists() {
            assert!(
                Instant::now() < deadline,
                "never switched:\n{}",
                daemon_log()
            );
            assert!(
                daemon.try_wait().unwrap().is_none(),
                "it ended:\n{}",
                daemon_log()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_millis(100));
        let pid: u32 = std::fs::read_to_string(&switched)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(pid, daemon.id(), "the same process");
        assert!(
            daemon_log().contains("klenba was updated to klenba 9.9.9 (fffffff); switching to it"),
            "{}",
            daemon_log()
        );

        // Still the background sync: a change from the laptop arrives.
        std::fs::create_dir_all(&laptop_files).unwrap();
        std::fs::write(laptop_files.join("after.txt"), "after the update").unwrap();
        assert!(klenba(&laptop, &["sync"], nothing).status.success());
        let deadline = Instant::now() + Duration::from_secs(20);
        while !desktop_files.join("after.txt").exists() {
            assert!(Instant::now() < deadline, "never synced:\n{}", daemon_log());
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(daemon.try_wait().unwrap().is_none(), "{}", daemon_log());
        daemon.kill().unwrap();
        daemon.wait().unwrap();
    })
    .await
    .unwrap();
    drop(server);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn history_and_restore_through_the_binary() {
    let server = TestServer::start().await;
    let code = server.invite("dana").await;
    let url = server.url.clone();
    let clock = server.clock.clone();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();

    tokio::task::spawn_blocking(move || {
        let (home, files) = (root.join("laptop"), root.join("files"));
        let signup = klenba(
            &home,
            &[
                "signup",
                &url,
                &code,
                "--key-file",
                "--device-name",
                "laptop",
            ],
            person(STRONG, None),
        );
        assert!(signup.status.success(), "{}", signup.stderr);
        let chosen = klenba(&home, &["folder", files.to_str().unwrap()], nothing);
        assert!(chosen.status.success(), "{}", chosen.stderr);
        let arg = |p: &str| files.join(p).to_str().unwrap().to_owned();
        let sync = || {
            let done = klenba(&home, &["sync"], nothing);
            assert!(done.status.success(), "{}{}", done.stdout, done.stderr);
        };

        // A file saved twice, a minute apart, and a folder of photos.
        std::fs::create_dir_all(files.join("docs")).unwrap();
        std::fs::create_dir_all(files.join("Photos")).unwrap();
        std::fs::write(files.join("docs/plan.txt"), "first plan").unwrap();
        for i in 0..3 {
            std::fs::write(files.join(format!("Photos/p{i}.jpg")), format!("photo {i}")).unwrap();
        }
        sync();
        clock.advance(60);
        std::fs::write(files.join("docs/plan.txt"), "second plan").unwrap();
        sync();

        // The file's versions, and the folder's changes.
        let versions = klenba(&home, &["history", &arg("docs/plan.txt")], nothing);
        assert!(versions.status.success(), "{}", versions.stderr);
        let out = &versions.stdout;
        assert!(
            out.contains("Versions of docs/plan.txt, newest first:"),
            "{out}"
        );
        let rows: Vec<&str> = out.lines().skip(1).collect();
        assert_eq!(rows.len(), 2, "{out}");
        assert!(
            rows[0].trim_start().starts_with("v2") && rows[0].contains("(current)"),
            "{out}"
        );
        assert!(
            rows[1].trim_start().starts_with("v1") && rows[1].contains("laptop"),
            "{out}"
        );
        let changes = klenba(&home, &["history", &arg("docs")], nothing);
        assert!(
            changes.stdout.contains("Changes in docs, newest first:"),
            "{}",
            changes.stdout
        );
        assert!(
            changes.stdout.contains("changed 1 file"),
            "{}",
            changes.stdout
        );
        let everything = klenba(&home, &["history"], nothing);
        assert!(
            everything.stdout.contains("Changes in your klenba folder"),
            "{}",
            everything.stdout
        );

        // Without a terminal, a restore shows what it would do and refuses.
        let asked = klenba(
            &home,
            &["restore", &arg("docs/plan.txt"), "--version", "1"],
            nothing,
        );
        assert!(!asked.status.success());
        assert!(
            asked
                .stdout
                .contains("Restoring docs/plan.txt to version 1:")
                && asked
                    .stdout
                    .contains("1 file put back to an earlier version"),
            "{}",
            asked.stdout
        );
        assert!(asked.stderr.contains("--yes"), "{}", asked.stderr);
        assert_eq!(
            std::fs::read_to_string(files.join("docs/plan.txt")).unwrap(),
            "second plan"
        );
        let restored = klenba(
            &home,
            &["restore", &arg("docs/plan.txt"), "--version", "1", "--yes"],
            nothing,
        );
        assert!(restored.status.success(), "{}", restored.stderr);
        assert!(restored.stdout.contains("Restored."), "{}", restored.stdout);
        assert_eq!(
            std::fs::read_to_string(files.join("docs/plan.txt")).unwrap(),
            "first plan"
        );

        // The photos deleted a minute later, then brought back as they were before that.
        clock.advance(60);
        for i in 0..3 {
            std::fs::remove_file(files.join(format!("Photos/p{i}.jpg"))).unwrap();
        }
        sync();
        let at = klenba_client::time::format_time(START + 90);
        let back = klenba(
            &home,
            &["restore", &arg("Photos"), "--at", &at, "--yes"],
            nothing,
        );
        assert!(back.status.success(), "{}{}", back.stdout, back.stderr);
        assert!(
            back.stdout.contains("3 files brought back"),
            "{}",
            back.stdout
        );
        for i in 0..3 {
            assert_eq!(
                std::fs::read_to_string(files.join(format!("Photos/p{i}.jpg"))).unwrap(),
                format!("photo {i}")
            );
        }

        // Outside the folder, and a time in another form.
        let outside = klenba(
            &home,
            &["restore", root.join("elsewhere").to_str().unwrap()],
            nothing,
        );
        assert!(!outside.status.success());
        assert!(
            outside.stderr.contains("not inside your klenba folder"),
            "{}",
            outside.stderr
        );
        let bad_time = klenba(
            &home,
            &["restore", &arg("Photos"), "--at", "yesterday"],
            nothing,
        );
        assert!(
            bad_time.stderr.contains("YYYY-MM-DD HH:MM"),
            "{}",
            bad_time.stderr
        );
    })
    .await
    .unwrap();
}
