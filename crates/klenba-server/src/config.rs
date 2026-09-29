//! Server configuration: a TOML file, overridden by `KLENBA_*` environment variables.
//!
//! ```toml
//! listen = "127.0.0.1:8080"
//! data_dir = "/var/lib/klenba"
//! trusted_proxies = ["127.0.0.1"]
//! ```

use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

pub const DEFAULT_LISTEN: &str = "127.0.0.1:8080";
pub const DEFAULT_DATA_DIR: &str = "data";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Where to serve HTTP.
    pub listen: SocketAddr,
    /// Holds the database, the server secret and the chunks.
    pub data_dir: PathBuf,
    /// Reverse proxies whose `X-Forwarded-For` header is believed.
    pub trusted_proxies: Vec<IpAddr>,
}

/// A setting that could not be used, named so the operator can fix it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub setting: String,
    pub problem: String,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid setting `{}`: {}", self.setting, self.problem)
    }
}

impl std::error::Error for ConfigError {}

fn invalid(setting: &str, problem: impl fmt::Display) -> ConfigError {
    ConfigError {
        setting: setting.to_owned(),
        problem: problem.to_string(),
    }
}

/// The settings a config file may contain.
const SETTINGS: &[&str] = &["listen", "data_dir", "trusted_proxies"];

#[derive(Default)]
struct FileConfig {
    listen: Option<String>,
    data_dir: Option<PathBuf>,
    trusted_proxies: Option<Vec<String>>,
}

fn read_file(path: &Path) -> Result<FileConfig, ConfigError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| invalid("config", format!("cannot read {}: {e}", path.display())))?;
    let table: toml::Table = text
        .parse()
        .map_err(|e: toml::de::Error| invalid("config", e.message()))?;
    if let Some(unknown) = table.keys().find(|k| !SETTINGS.contains(&k.as_str())) {
        return Err(invalid(unknown, "unknown setting"));
    }
    let string = |key: &str| -> Result<Option<String>, ConfigError> {
        table
            .get(key)
            .map(|v| {
                v.as_str()
                    .map(String::from)
                    .ok_or_else(|| invalid(key, "must be a string"))
            })
            .transpose()
    };
    let trusted_proxies = table
        .get("trusted_proxies")
        .map(|v| {
            v.as_array()
                .and_then(|items| {
                    items
                        .iter()
                        .map(|i| i.as_str().map(String::from))
                        .collect::<Option<Vec<_>>>()
                })
                .ok_or_else(|| invalid("trusted_proxies", "must be a list of strings"))
        })
        .transpose()?;
    Ok(FileConfig {
        listen: string("listen")?,
        data_dir: string("data_dir")?.map(PathBuf::from),
        trusted_proxies,
    })
}

impl Config {
    /// Reads `file` (if given), then applies `KLENBA_LISTEN`, `KLENBA_DATA_DIR` and
    /// `KLENBA_TRUSTED_PROXIES` (comma-separated) from `env`.
    pub fn load(file: Option<&Path>, env: &HashMap<String, String>) -> Result<Config, ConfigError> {
        let from_file = match file {
            Some(path) => read_file(path)?,
            None => FileConfig::default(),
        };

        let listen_text = env
            .get("KLENBA_LISTEN")
            .cloned()
            .or(from_file.listen)
            .unwrap_or_else(|| DEFAULT_LISTEN.to_owned());
        let listen = listen_text.parse::<SocketAddr>().map_err(|_| {
            invalid(
                "listen",
                format!("`{listen_text}` is not an address like 127.0.0.1:8080"),
            )
        })?;

        let data_dir = env
            .get("KLENBA_DATA_DIR")
            .map(PathBuf::from)
            .or(from_file.data_dir)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_DATA_DIR));
        if data_dir.as_os_str().is_empty() {
            return Err(invalid("data_dir", "must not be empty"));
        }

        let proxies: Vec<String> = match env.get("KLENBA_TRUSTED_PROXIES") {
            Some(list) => list
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect(),
            None => from_file.trusted_proxies.unwrap_or_default(),
        };
        let trusted_proxies = proxies
            .iter()
            .map(|p| {
                p.parse::<IpAddr>()
                    .map_err(|_| invalid("trusted_proxies", format!("`{p}` is not an IP address")))
            })
            .collect::<Result<_, _>>()?;

        Ok(Config {
            listen,
            data_dir,
            trusted_proxies,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn file(contents: &str) -> tempfile::NamedTempFile {
        let f = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(f.path(), contents).unwrap();
        f
    }

    #[test]
    fn defaults() {
        let config = Config::load(None, &env(&[])).unwrap();
        assert_eq!(config.listen, "127.0.0.1:8080".parse().unwrap());
        assert_eq!(config.data_dir, PathBuf::from("data"));
        assert!(config.trusted_proxies.is_empty());
    }

    #[test]
    fn file_then_environment() {
        let f = file(
            "listen = \"0.0.0.0:9000\"\ndata_dir = \"/srv/klenba\"\ntrusted_proxies = [\"10.0.0.1\"]\n",
        );
        let config = Config::load(Some(f.path()), &env(&[])).unwrap();
        assert_eq!(config.listen, "0.0.0.0:9000".parse().unwrap());
        assert_eq!(config.data_dir, PathBuf::from("/srv/klenba"));
        assert_eq!(
            config.trusted_proxies,
            vec!["10.0.0.1".parse::<IpAddr>().unwrap()]
        );

        let overridden = Config::load(
            Some(f.path()),
            &env(&[
                ("KLENBA_LISTEN", "127.0.0.1:7000"),
                ("KLENBA_TRUSTED_PROXIES", "::1, 10.0.0.2"),
            ]),
        )
        .unwrap();
        assert_eq!(overridden.listen, "127.0.0.1:7000".parse().unwrap());
        assert_eq!(overridden.data_dir, PathBuf::from("/srv/klenba"));
        assert_eq!(overridden.trusted_proxies.len(), 2);
    }

    #[test]
    fn invalid_settings_are_named() {
        let err = Config::load(None, &env(&[("KLENBA_LISTEN", "localhost")])).unwrap_err();
        assert_eq!(err.setting, "listen");
        assert!(err.to_string().starts_with("invalid setting `listen`"));

        let f = file("listen = \"nope\"\n");
        assert_eq!(
            Config::load(Some(f.path()), &env(&[])).unwrap_err().setting,
            "listen"
        );

        let f = file("trusted_proxies = [\"proxy.local\"]\n");
        assert_eq!(
            Config::load(Some(f.path()), &env(&[])).unwrap_err().setting,
            "trusted_proxies"
        );

        let f = file("listn = \"127.0.0.1:1\"\n");
        assert_eq!(
            Config::load(Some(f.path()), &env(&[])).unwrap_err().setting,
            "listn"
        );

        let f = file("data_dir = 5\n");
        assert_eq!(
            Config::load(Some(f.path()), &env(&[])).unwrap_err().setting,
            "data_dir"
        );
    }
}
