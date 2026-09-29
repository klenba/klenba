use klenba_core::{NamespaceId, UserId};
use klenba_protocol::DeviceId;

use super::*;
use crate::config::{AccountConfig, KeyStorage};

/// Records commands; fails the ones listed.
#[derive(Default)]
struct Fake {
    ran: Vec<String>,
    failing: Vec<&'static str>,
}

impl Runner for Fake {
    fn run(&mut self, program: &str, args: &[&str]) -> std::result::Result<String, String> {
        let line = format!("{program} {}", args.join(" "));
        self.ran.push(line.clone());
        if self.failing.iter().any(|f| line.starts_with(f)) {
            return Err("failed".into());
        }
        Ok(if program == "id" {
            "501".into()
        } else {
            String::new()
        })
    }
}

struct World {
    _dir: tempfile::TempDir,
    paths: Paths,
    home: PathBuf,
}

fn world(signed_in: bool) -> World {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths {
        config_dir: dir.path().join("cfg"),
        data_dir: dir.path().join("data"),
    };
    let home = dir.path().join("home");
    if signed_in {
        config::save(
            &paths,
            &AccountConfig {
                server: "https://files.example.org".into(),
                username: "bob".into(),
                user_id: UserId::from_bytes([1; 16]),
                namespace_id: NamespaceId::from_bytes([2; 16]),
                device_id: DeviceId::from_bytes([3; 16]),
                key_storage: KeyStorage::Keychain,
                folder: Some(home.join("Klenba")),
                device_name: "laptop".into(),
            },
        )
        .unwrap();
    }
    World {
        _dir: dir,
        paths,
        home,
    }
}

fn setup(w: &World, platform: Platform) -> Setup {
    Setup {
        platform,
        home: w.home.clone(),
        xdg_config: None,
        exe: PathBuf::from("/opt/klenba 1.0/bin/klenba"),
        klenba_home: None,
    }
}

#[test]
fn the_systemd_unit() {
    let w = world(false);
    let mut s = setup(&w, Platform::Linux);
    let unit = systemd_unit(&s);
    assert!(
        unit.contains("ExecStart=\"/opt/klenba 1.0/bin/klenba\" daemon\n"),
        "{unit}"
    );
    assert!(unit.contains("Restart=on-failure\n") && unit.contains("WantedBy=default.target\n"));
    assert!(!unit.contains("Environment="));
    s.klenba_home = Some(PathBuf::from("/tmp/k 100%"));
    assert!(systemd_unit(&s).contains("Environment=\"KLENBA_HOME=/tmp/k 100%%\"\n"));
}

#[test]
fn the_launch_agent() {
    let w = world(false);
    let mut s = setup(&w, Platform::MacOs);
    s.klenba_home = Some(PathBuf::from("/tmp/a&b"));
    let plist = launch_agent(
        &s,
        Path::new("/Apps/klenba.app/Contents/MacOS/klenba"),
        Some("klenba.daemon"),
    );
    assert!(plist.contains("<key>Label</key><string>klenba.daemon</string>"));
    assert!(plist.contains("<string>/Apps/klenba.app/Contents/MacOS/klenba</string>\n    <string>daemon</string>\n    <string>--log-file</string>"));
    assert!(plist.contains(&format!(
        "<string>{}</string>",
        w.home.join("Library/Logs/klenba/daemon.log").display()
    )));
    assert!(
        plist.contains("<key>KeepAlive</key>\n  <dict><key>SuccessfulExit</key><false/></dict>"),
        "restarted after a crash only"
    );
    assert!(plist.contains("<key>RunAtLoad</key><true/>"));
    assert!(plist.contains("<key>KLENBA_HOME</key><string>/tmp/a&amp;b</string>"));
    assert!(plist.contains("<key>AssociatedBundleIdentifiers</key>"));
    assert!(
        !launch_agent(&setup(&w, Platform::MacOs), &s.exe, None)
            .contains("AssociatedBundleIdentifiers")
    );
}

#[test]
fn start_and_stop_on_linux() {
    let w = world(true);
    let s = setup(&w, Platform::Linux);
    let mut fake = Fake::default();
    let said = start(&w.paths, &s, &mut fake).unwrap();
    assert!(
        said.contains("Klenba") && said.contains("klenba stop"),
        "{said}"
    );
    let unit = w.home.join(".config/systemd/user/klenba.service");
    assert_eq!(std::fs::read_to_string(&unit).unwrap(), systemd_unit(&s));
    assert_eq!(
        fake.ran,
        vec![
            "systemctl --user show-environment",
            "systemctl --user daemon-reload",
            "systemctl --user enable klenba.service",
            "systemctl --user restart klenba.service",
        ]
    );
    assert_eq!(installed(&w.paths).unwrap().file, unit);

    // Again: replaced, and restarted with the new unit.
    let mut again = Fake::default();
    start(&w.paths, &s, &mut again).unwrap();
    assert_eq!(
        again.ran.last().unwrap(),
        "systemctl --user restart klenba.service"
    );

    let mut fake = Fake::default();
    assert_eq!(
        stop(&w.paths, &mut fake).unwrap(),
        "Background sync stopped and removed."
    );
    assert_eq!(
        fake.ran,
        vec![
            "systemctl --user disable --now klenba.service",
            "systemctl --user daemon-reload"
        ]
    );
    assert!(!unit.exists() && installed(&w.paths).is_none());
    let mut fake = Fake::default();
    assert!(stop(&w.paths, &mut fake).unwrap().contains("not set up"));
    assert!(
        fake.ran.is_empty(),
        "nothing to run when nothing was installed"
    );
}

#[test]
fn xdg_config_home_is_used_for_the_unit() {
    let w = world(true);
    let mut s = setup(&w, Platform::Linux);
    s.xdg_config = Some(w.home.join("cfg"));
    start(&w.paths, &s, &mut Fake::default()).unwrap();
    assert!(w.home.join("cfg/systemd/user/klenba.service").exists());
}

#[test]
fn no_systemd_user_session() {
    let w = world(true);
    let s = setup(&w, Platform::Linux);
    let mut fake = Fake {
        failing: vec!["systemctl --user show-environment"],
        ..Fake::default()
    };
    let err = start(&w.paths, &s, &mut fake).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Usage);
    assert!(err.to_string().contains("klenba daemon"), "{err}");
    assert!(!s.service_file().exists() && installed(&w.paths).is_none());
}

#[test]
fn not_signed_in() {
    let w = world(false);
    let mut fake = Fake::default();
    let err = start(&w.paths, &setup(&w, Platform::Linux), &mut fake).unwrap_err();
    assert_eq!(err.kind, ErrorKind::NotSignedIn);
    assert!(fake.ran.is_empty());
    assert!(!setup(&w, Platform::Linux).service_file().exists());
}

#[test]
fn start_and_stop_on_macos() {
    let w = world(true);
    let s = setup(&w, Platform::MacOs);
    let plist = w.home.join("Library/LaunchAgents/klenba.daemon.plist");
    // Nothing loaded yet: taking it out first fails, which is fine.
    let mut fake = Fake {
        failing: vec!["launchctl bootout"],
        ..Fake::default()
    };
    start(&w.paths, &s, &mut fake).unwrap();
    assert_eq!(
        fake.ran,
        vec![
            "id -u".to_owned(),
            "launchctl bootout gui/501/klenba.daemon".to_owned(),
            format!("launchctl bootstrap gui/501 {}", plist.display()),
        ]
    );
    assert_eq!(
        std::fs::read_to_string(&plist).unwrap(),
        launch_agent(&s, &s.exe, None)
    );
    assert!(w.home.join("Library/Logs/klenba").is_dir());

    let mut fake = Fake::default();
    stop(&w.paths, &mut fake).unwrap();
    assert_eq!(
        fake.ran,
        vec!["id -u", "launchctl bootout gui/501/klenba.daemon"]
    );
    assert!(!plist.exists());
}
