//! `klenba start` and `klenba stop`: a per-user service that runs `klenba daemon` now and
//! at every login. A systemd user unit on Linux, a launch agent on macOS. `start` records
//! what it installed in the data directory, so `stop` (and `logout`) remove exactly that
//! and never a service some other account on this computer set up.
//!
//! On macOS the launch agent runs a copy of klenba inside a small app bundle: macOS
//! silently keeps a plain program started by launchd off the local network, and only asks
//! (and lists it in System Settings) for one in a bundle.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::{self, Paths};
use crate::error::{Error, ErrorKind, Result};
use crate::sync::folder::folder_of;

pub const UNIT: &str = "klenba.service";
pub const LABEL: &str = "klenba.daemon";
/// The app bundle's identifier: the launch agent's label.
pub const BUNDLE_ID: &str = LABEL;
const APP: &str = "klenba.app";
const RECORD: &str = "service.toml";

/// Runs service-manager commands (`systemctl`, `launchctl`, `id`): the real ones, or a
/// fake in tests.
pub trait Runner {
    /// Runs `program` with `args`; its standard output on success, a message on failure.
    fn run(&mut self, program: &str, args: &[&str]) -> std::result::Result<String, String>;
}

/// The computer's own commands.
pub struct System;

impl Runner for System {
    fn run(&mut self, program: &str, args: &[&str]) -> std::result::Result<String, String> {
        let output = std::process::Command::new(program)
            .args(args)
            .output()
            .map_err(|e| format!("{program}: {e}"))?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    Linux,
    MacOs,
}

impl Platform {
    pub fn current() -> Option<Platform> {
        match std::env::consts::OS {
            "linux" => Some(Platform::Linux),
            "macos" => Some(Platform::MacOs),
            _ => None,
        }
    }
}

/// Where the service goes, and what it runs.
#[derive(Debug, Clone)]
pub struct Setup {
    pub platform: Platform,
    /// The user's home directory.
    pub home: PathBuf,
    /// `XDG_CONFIG_HOME`, when set (Linux).
    pub xdg_config: Option<PathBuf>,
    /// The klenba executable to run.
    pub exe: PathBuf,
    /// `KLENBA_HOME`, passed on so the daemon uses the same account.
    pub klenba_home: Option<PathBuf>,
}

impl Setup {
    /// This computer, this user, this executable.
    pub fn here() -> Result<Setup> {
        let platform = Platform::current()
            .ok_or_else(|| Error::usage("background sync runs on Linux and macOS only"))?;
        let var = |name| {
            std::env::var_os(name)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        Ok(Setup {
            platform,
            home: var("HOME")
                .ok_or_else(|| Error::other("cannot find your home directory (HOME is not set)"))?,
            xdg_config: var("XDG_CONFIG_HOME"),
            exe: std::env::current_exe()
                .map_err(|e| Error::other(format!("cannot find the klenba program: {e}")))?,
            klenba_home: var("KLENBA_HOME"),
        })
    }

    /// Where the service file goes.
    pub fn service_file(&self) -> PathBuf {
        match self.platform {
            Platform::Linux => self
                .xdg_config
                .clone()
                .unwrap_or_else(|| self.home.join(".config"))
                .join("systemd/user")
                .join(UNIT),
            Platform::MacOs => self
                .home
                .join("Library/LaunchAgents")
                .join(format!("{LABEL}.plist")),
        }
    }

    pub fn log_dir(&self) -> PathBuf {
        self.home.join("Library/Logs/klenba")
    }

    /// Where the app bundle goes (macOS).
    pub fn app_dir(&self) -> PathBuf {
        self.home
            .join("Library/Application Support/klenba")
            .join(APP)
    }
}

/// What `klenba start` installed, recorded in the data directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    pub platform: Platform,
    pub file: PathBuf,
    /// The app bundle (macOS).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<PathBuf>,
}

fn record_path(paths: &Paths) -> PathBuf {
    paths.data_dir.join(RECORD)
}

pub fn installed(paths: &Paths) -> Option<Installed> {
    toml::from_str(&std::fs::read_to_string(record_path(paths)).ok()?).ok()
}

/// A path as systemd reads it in `ExecStart=` and `Environment=`: quoted, with `\`, `"`
/// and `%` escaped.
fn systemd_quote(text: &str) -> String {
    let escaped = text
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%");
    format!("\"{escaped}\"")
}

/// The systemd user unit.
pub fn systemd_unit(setup: &Setup) -> String {
    let mut unit =
        String::from("[Unit]\nDescription=klenba: keeps your folder in sync\n\n[Service]\n");
    unit.push_str(&format!(
        "ExecStart={} daemon\n",
        systemd_quote(&setup.exe.to_string_lossy())
    ));
    if let Some(home) = &setup.klenba_home {
        unit.push_str(&format!(
            "Environment={}\n",
            systemd_quote(&format!("KLENBA_HOME={}", home.to_string_lossy()))
        ));
    }
    unit.push_str("Restart=on-failure\nRestartSec=10\n\n[Install]\nWantedBy=default.target\n");
    unit
}

const PLIST_HEADER: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
     <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
     <plist version=\"1.0\">\n<dict>\n";

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The launch agent. `program` is the executable it runs (inside the app bundle, if
/// there is one; its identifier goes in `bundle`).
pub fn launch_agent(setup: &Setup, program: &Path, bundle: Option<&str>) -> String {
    let string = |s: &str| format!("<string>{}</string>", xml(s));
    let log = setup.log_dir().join("daemon.log");
    let err = setup.log_dir().join("daemon.err");
    let mut plist = String::from(PLIST_HEADER);
    plist.push_str(&format!("  <key>Label</key>{}\n", string(LABEL)));
    plist.push_str("  <key>ProgramArguments</key>\n  <array>\n");
    for arg in [
        &*program.to_string_lossy(),
        "daemon",
        "--log-file",
        &log.to_string_lossy(),
    ] {
        plist.push_str(&format!("    {}\n", string(arg)));
    }
    plist.push_str("  </array>\n");
    if let Some(home) = &setup.klenba_home {
        plist.push_str(&format!(
            "  <key>EnvironmentVariables</key>\n  <dict><key>KLENBA_HOME</key>{}</dict>\n",
            string(&home.to_string_lossy())
        ));
    }
    if let Some(bundle) = bundle {
        plist.push_str(&format!(
            "  <key>AssociatedBundleIdentifiers</key>\n  <array>{}</array>\n",
            string(bundle)
        ));
    }
    plist.push_str(
        "  <key>RunAtLoad</key><true/>\n  <key>KeepAlive</key>\n  <dict><key>SuccessfulExit</key><false/></dict>\n",
    );
    plist.push_str(&format!(
        "  <key>StandardErrorPath</key>{}\n",
        string(&err.to_string_lossy())
    ));
    plist.push_str("</dict>\n</plist>\n");
    plist
}

/// The app bundle's `Info.plist`: an identifier for System Settings to list klenba under,
/// no Dock icon, and the reason macOS shows when it asks for local network access.
pub fn info_plist() -> String {
    let version = env!("CARGO_PKG_VERSION");
    let mut plist = String::from(PLIST_HEADER);
    for (key, value) in [
        ("CFBundleIdentifier", BUNDLE_ID),
        ("CFBundleName", "klenba"),
        ("CFBundleExecutable", "klenba"),
        ("CFBundlePackageType", "APPL"),
        ("CFBundleInfoDictionaryVersion", "6.0"),
        ("CFBundleVersion", version),
        ("CFBundleShortVersionString", version),
        (
            "NSLocalNetworkUsageDescription",
            "klenba keeps your folder in sync with your klenba server, which may be on your local network.",
        ),
    ] {
        plist.push_str(&format!(
            "  <key>{key}</key><string>{}</string>\n",
            xml(value)
        ));
    }
    plist.push_str("  <key>LSUIElement</key><true/>\n</dict>\n</plist>\n");
    plist
}

/// Builds the app bundle, replacing one already there: a copy of the klenba executable,
/// its `Info.plist` and an ad-hoc signature. Returns the executable inside it.
pub fn build_app(setup: &Setup, runner: &mut dyn Runner) -> Result<PathBuf> {
    let app = setup.app_dir();
    // Built beside the old one, which is replaced only once the new one is complete.
    let building = app.with_file_name(format!("{APP}.new"));
    remove_dir(&building)?;
    write_file(&building.join("Contents/Info.plist"), &info_plist())?;
    let exe = building.join("Contents/MacOS/klenba");
    std::fs::create_dir_all(building.join("Contents/MacOS"))
        .and_then(|()| std::fs::copy(&setup.exe, &exe))
        .map_err(|e| {
            Error::other(format!(
                "cannot copy {} into {}: {e}",
                setup.exe.display(),
                building.display()
            ))
        })?;
    runner
        .run(
            "codesign",
            &["--force", "--sign", "-", &building.to_string_lossy()],
        )
        .map_err(|e| failed("codesign", e))?;
    remove_dir(&app)?;
    std::fs::rename(&building, &app)
        .map_err(|e| Error::other(format!("cannot move {}: {e}", building.display())))?;
    Ok(app.join("Contents/MacOS/klenba"))
}

fn write_file(path: &Path, contents: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| Error::other(format!("cannot create {}: {e}", dir.display())))?;
    }
    std::fs::write(path, contents)
        .map_err(|e| Error::other(format!("cannot write {}: {e}", path.display())))
}

fn failed(what: &str, why: String) -> Error {
    Error::other(format!("{what} failed: {why}"))
}

/// Installs and starts the service, replacing one already there. Returns what to tell
/// the person.
pub fn start(paths: &Paths, setup: &Setup, runner: &mut dyn Runner) -> Result<String> {
    let config = config::require(paths)?;
    let folder = folder_of(&config)?;
    let file = setup.service_file();
    let mut app = None;
    match setup.platform {
        Platform::Linux => {
            runner.run("systemctl", &["--user", "show-environment"]).map_err(|_| {
                Error::new(
                    ErrorKind::Usage,
                    "there is no systemd user session here to run background sync in; run `klenba daemon` \
                     yourself instead (in a terminal, tmux, or however this computer starts programs at login)",
                )
            })?;
            write_file(&file, &systemd_unit(setup))?;
            for args in [
                &["--user", "daemon-reload"][..],
                &["--user", "enable", UNIT],
                &["--user", "restart", UNIT],
            ] {
                runner
                    .run("systemctl", args)
                    .map_err(|e| failed(&format!("systemctl {}", args.join(" ")), e))?;
            }
        }
        Platform::MacOs => {
            let uid = runner.run("id", &["-u"]).map_err(|e| failed("id -u", e))?;
            std::fs::create_dir_all(setup.log_dir()).map_err(|e| {
                Error::other(format!("cannot create {}: {e}", setup.log_dir().display()))
            })?;
            let domain = format!("gui/{uid}");
            // Replacing: a service already loaded is taken out first, before its program is.
            let _ = runner.run("launchctl", &["bootout", &format!("{domain}/{LABEL}")]);
            let program = build_app(setup, runner)?;
            write_file(&file, &launch_agent(setup, &program, Some(BUNDLE_ID)))?;
            app = Some(setup.app_dir());
            runner
                .run(
                    "launchctl",
                    &["bootstrap", &domain, &file.to_string_lossy()],
                )
                .map_err(|e| failed("launchctl bootstrap", e))?;
        }
    }
    let record = Installed {
        platform: setup.platform,
        file,
        app,
    };
    write_file(
        &record_path(paths),
        &toml::to_string(&record).expect("plain data serializes"),
    )?;
    Ok(format!(
        "klenba now keeps {} in sync in the background, and starts again when you log in. \
         `klenba status` shows what it is doing; `klenba stop` turns it off.",
        folder.display()
    ))
}

/// Stops and removes the service `klenba start` installed. Returns what to tell the person.
pub fn stop(paths: &Paths, runner: &mut dyn Runner) -> Result<String> {
    let Some(installed) = installed(paths) else {
        return Ok("Background sync is not set up on this computer.".into());
    };
    // A service that could not be stopped is left installed, so stopping can be tried
    // again, and the person is told why.
    let not_stopped = |e: String| Error::other(format!("could not stop background sync: {e}"));
    let mut also = String::new();
    match installed.platform {
        Platform::Linux => {
            runner
                .run("systemctl", &["--user", "disable", "--now", UNIT])
                .map_err(not_stopped)?;
            remove(&installed.file)?;
            if let Err(e) = runner.run("systemctl", &["--user", "daemon-reload"]) {
                also = format!(
                    " systemd has not reloaded its services yet ({e}); it will at the next login."
                );
            }
        }
        Platform::MacOs => {
            let uid = runner.run("id", &["-u"]).map_err(not_stopped)?;
            let service = format!("gui/{uid}/{LABEL}");
            // Taking out what is not loaded fails too, which is fine: it is stopped.
            if let Err(e) = runner.run("launchctl", &["bootout", &service])
                && runner.run("launchctl", &["print", &service]).is_ok()
            {
                return Err(not_stopped(e));
            }
            remove(&installed.file)?;
            if let Some(app) = installed.app.as_deref().filter(|a| a.ends_with(APP)) {
                remove_dir(app)?;
            }
        }
    }
    remove(&record_path(paths))?;
    Ok(format!("Background sync stopped and removed.{also}"))
}

fn remove(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(Error::other(format!(
            "cannot remove {}: {e}",
            path.display()
        ))),
        _ => Ok(()),
    }
}

fn remove_dir(path: &Path) -> Result<()> {
    match std::fs::remove_dir_all(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(Error::other(format!(
            "cannot remove {}: {e}",
            path.display()
        ))),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests;
