//! Server configuration: a TOML file, overridden by `KLENBA_*` environment variables.
//!
//! ```toml
//! listen = "127.0.0.1:8080"
//! data_dir = "/var/lib/klenba"
//! trusted_proxies = ["127.0.0.1"]
//! chunk_store = "s3"             # or "disk", the default
//! s3_endpoint = "https://<account>.r2.cloudflarestorage.com"
//! s3_bucket = "klenba"
//! s3_access_key_id = "..."
//! s3_secret_access_key_file = "/run/secrets/klenba_s3_secret"
//! backup_key_file = "/run/secrets/klenba_backup_key"
//! ```
//!
//! The S3 secret key comes only from `KLENBA_S3_SECRET_ACCESS_KEY` or the file named by
//! `s3_secret_access_key_file`, and the backup key only from `KLENBA_BACKUP_KEY` or the
//! file named by `backup_key_file`: never from the config file itself.

use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use crate::backup::BackupKey;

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
    /// Where chunk bytes are kept.
    pub chunk_store: ChunkStore,
    /// What backups are encrypted with. None: no backups.
    pub backup_key: Option<BackupKey>,
}

/// Where chunk bytes are kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChunkStore {
    /// The data directory's `chunks/`.
    Disk,
    /// An S3-compatible bucket.
    S3(S3Settings),
}

impl ChunkStore {
    /// How the database records it: `disk`, or `s3:<endpoint>/<bucket>`.
    pub fn identity(&self) -> String {
        match self {
            ChunkStore::Disk => "disk".to_owned(),
            ChunkStore::S3(s3) => format!(
                "s3:{}/{}",
                s3.endpoint.as_str().trim_end_matches('/'),
                s3.bucket
            ),
        }
    }
}

/// An S3-compatible bucket and the credentials to reach it.
#[derive(Clone, PartialEq, Eq)]
pub struct S3Settings {
    pub endpoint: reqwest::Url,
    pub bucket: String,
    pub region: String,
    pub access_key_id: String,
    pub secret_access_key: String,
}

impl fmt::Debug for S3Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3Settings")
            .field("endpoint", &self.endpoint.as_str())
            .field("bucket", &self.bucket)
            .field("region", &self.region)
            .field("access_key_id", &self.access_key_id)
            .field("secret_access_key", &"(hidden)")
            .finish()
    }
}

/// The setting that would hold the secret key, refused in the config file.
const SECRET_IN_FILE: &str = "s3_secret_access_key";
/// The setting that would hold the backup key, refused in the config file.
const BACKUP_KEY_IN_FILE: &str = "backup_key";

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
const SETTINGS: &[&str] = &[
    "listen",
    "data_dir",
    "trusted_proxies",
    "chunk_store",
    "s3_endpoint",
    "s3_bucket",
    "s3_region",
    "s3_access_key_id",
    "s3_secret_access_key_file",
    "backup_key_file",
];

#[derive(Default)]
struct FileConfig {
    listen: Option<String>,
    data_dir: Option<PathBuf>,
    trusted_proxies: Option<Vec<String>>,
    chunk_store: Option<String>,
    s3_endpoint: Option<String>,
    s3_bucket: Option<String>,
    s3_region: Option<String>,
    s3_access_key_id: Option<String>,
    s3_secret_access_key_file: Option<PathBuf>,
    backup_key_file: Option<PathBuf>,
}

fn read_file(path: &Path) -> Result<FileConfig, ConfigError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| invalid("config", format!("cannot read {}: {e}", path.display())))?;
    let table: toml::Table = text
        .parse()
        .map_err(|e: toml::de::Error| invalid("config", e.message()))?;
    if table.contains_key(SECRET_IN_FILE) {
        return Err(invalid(
            SECRET_IN_FILE,
            "the secret key does not belong in the config file: set \
             KLENBA_S3_SECRET_ACCESS_KEY, or put it in a file named by s3_secret_access_key_file",
        ));
    }
    if table.contains_key(BACKUP_KEY_IN_FILE) {
        return Err(invalid(
            BACKUP_KEY_IN_FILE,
            "the backup key does not belong in the config file: set KLENBA_BACKUP_KEY, \
             or put it in a file named by backup_key_file",
        ));
    }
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
        chunk_store: string("chunk_store")?,
        s3_endpoint: string("s3_endpoint")?,
        s3_bucket: string("s3_bucket")?,
        s3_region: string("s3_region")?,
        s3_access_key_id: string("s3_access_key_id")?,
        s3_secret_access_key_file: string("s3_secret_access_key_file")?.map(PathBuf::from),
        backup_key_file: string("backup_key_file")?.map(PathBuf::from),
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

        let from = |key: &str, file: Option<String>| {
            env.get(key).filter(|v| !v.is_empty()).cloned().or(file)
        };
        let chunk_store = match from("KLENBA_CHUNK_STORE", from_file.chunk_store).as_deref() {
            None | Some("disk") => ChunkStore::Disk,
            Some("s3") => {
                let required = |setting: &str, value: Option<String>| {
                    value
                        .filter(|v| !v.trim().is_empty())
                        .ok_or_else(|| invalid(setting, "is required when chunk_store is `s3`"))
                };
                let endpoint_text = required(
                    "s3_endpoint",
                    from("KLENBA_S3_ENDPOINT", from_file.s3_endpoint),
                )?;
                let endpoint = s3_endpoint(&endpoint_text)?;
                let secret_file = env
                    .get("KLENBA_S3_SECRET_ACCESS_KEY_FILE")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
                    .or(from_file.s3_secret_access_key_file);
                ChunkStore::S3(S3Settings {
                    endpoint,
                    bucket: required("s3_bucket", from("KLENBA_S3_BUCKET", from_file.s3_bucket))?,
                    region: from("KLENBA_S3_REGION", from_file.s3_region)
                        .unwrap_or_else(|| "auto".to_owned()),
                    access_key_id: required(
                        "s3_access_key_id",
                        from("KLENBA_S3_ACCESS_KEY_ID", from_file.s3_access_key_id),
                    )?,
                    secret_access_key: s3_secret(env, secret_file.as_deref())?,
                })
            }
            Some(other) => {
                return Err(invalid(
                    "chunk_store",
                    format!("`{other}` is not `disk` or `s3`"),
                ));
            }
        };

        let key_file = env
            .get("KLENBA_BACKUP_KEY_FILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or(from_file.backup_key_file);
        let backup_key = backup_key(env, key_file.as_deref())?;
        if let Some((setting, _)) = &backup_key
            && chunk_store == ChunkStore::Disk
        {
            return Err(invalid(
                setting,
                "backups go to the chunk bucket, so they need chunk_store = `s3`",
            ));
        }

        Ok(Config {
            listen,
            data_dir,
            trusted_proxies,
            chunk_store,
            backup_key: backup_key.map(|(_, key)| key),
        })
    }
}

/// An S3 endpoint: HTTPS, or plain HTTP only to this computer, so credentials and chunks
/// never cross a network in the clear.
fn s3_endpoint(text: &str) -> Result<reqwest::Url, ConfigError> {
    let url = reqwest::Url::parse(text)
        .map_err(|_| invalid("s3_endpoint", format!("`{text}` is not a URL")))?;
    let local = url.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    match url.scheme() {
        "https" => Ok(url),
        "http" if local => Ok(url),
        _ => Err(invalid(
            "s3_endpoint",
            "must be HTTPS, except to this computer (localhost)",
        )),
    }
}

/// The secret key: `KLENBA_S3_SECRET_ACCESS_KEY`, or the contents of the named file.
fn s3_secret(env: &HashMap<String, String>, file: Option<&Path>) -> Result<String, ConfigError> {
    if let Some(secret) = env
        .get("KLENBA_S3_SECRET_ACCESS_KEY")
        .filter(|v| !v.is_empty())
    {
        return Ok(secret.clone());
    }
    let setting = "s3_secret_access_key_file";
    let Some(path) = file else {
        return Err(invalid(
            setting,
            "the secret key is required when chunk_store is `s3`: set \
             KLENBA_S3_SECRET_ACCESS_KEY, or name a file holding it here",
        ));
    };
    let secret = std::fs::read_to_string(path)
        .map_err(|e| invalid(setting, format!("cannot read {}: {e}", path.display())))?;
    let secret = secret.trim();
    if secret.is_empty() {
        return Err(invalid(setting, format!("{} is empty", path.display())));
    }
    Ok(secret.to_owned())
}

/// The backup key, with the setting it came from: `KLENBA_BACKUP_KEY`, or the contents of
/// the named file. None when neither is set.
fn backup_key(
    env: &HashMap<String, String>,
    file: Option<&Path>,
) -> Result<Option<(&'static str, BackupKey)>, ConfigError> {
    const HOW: &str = "64 hexadecimal digits, as `klenba-server admin backup-key` prints";
    if let Some(text) = env.get("KLENBA_BACKUP_KEY").filter(|v| !v.is_empty()) {
        let key = BackupKey::parse(text)
            .ok_or_else(|| invalid(BACKUP_KEY_IN_FILE, format!("must be {HOW}")))?;
        return Ok(Some((BACKUP_KEY_IN_FILE, key)));
    }
    let Some(path) = file else {
        return Ok(None);
    };
    let setting = "backup_key_file";
    let text = std::fs::read_to_string(path)
        .map_err(|e| invalid(setting, format!("cannot read {}: {e}", path.display())))?;
    let key = BackupKey::parse(&text)
        .ok_or_else(|| invalid(setting, format!("{} does not hold {HOW}", path.display())))?;
    Ok(Some((setting, key)))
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

    const S3_FILE: &str = "chunk_store = \"s3\"\ns3_endpoint = \"https://acct.r2.cloudflarestorage.com\"\n\
                           s3_bucket = \"klenba\"\ns3_access_key_id = \"AKID\"\n";

    #[test]
    fn disk_by_default() {
        assert_eq!(
            Config::load(None, &env(&[])).unwrap().chunk_store,
            ChunkStore::Disk
        );
    }

    #[test]
    fn a_bucket_with_the_secret_from_the_environment() {
        let f = file(S3_FILE);
        let config = Config::load(
            Some(f.path()),
            &env(&[("KLENBA_S3_SECRET_ACCESS_KEY", "s3cret")]),
        )
        .unwrap();
        let ChunkStore::S3(s3) = config.chunk_store else {
            panic!("not s3")
        };
        assert_eq!(
            s3.endpoint.as_str(),
            "https://acct.r2.cloudflarestorage.com/"
        );
        assert_eq!((s3.bucket.as_str(), s3.region.as_str()), ("klenba", "auto"));
        assert_eq!(
            (s3.access_key_id.as_str(), s3.secret_access_key.as_str()),
            ("AKID", "s3cret")
        );
        assert!(!format!("{s3:?}").contains("s3cret"), "never printed");

        // Every setting from the environment instead.
        let config = Config::load(
            None,
            &env(&[
                ("KLENBA_CHUNK_STORE", "s3"),
                ("KLENBA_S3_ENDPOINT", "http://localhost:9000"),
                ("KLENBA_S3_BUCKET", "b"),
                ("KLENBA_S3_REGION", "eu-west-1"),
                ("KLENBA_S3_ACCESS_KEY_ID", "k"),
                ("KLENBA_S3_SECRET_ACCESS_KEY", "s"),
            ]),
        )
        .unwrap();
        let ChunkStore::S3(s3) = config.chunk_store else {
            panic!("not s3")
        };
        assert_eq!((s3.bucket.as_str(), s3.region.as_str()), ("b", "eu-west-1"));
    }

    #[test]
    fn the_secret_from_a_file() {
        let secret = file("from a file\n");
        let f = file(&format!(
            "{S3_FILE}s3_secret_access_key_file = \"{}\"\n",
            secret.path().display()
        ));
        let ChunkStore::S3(s3) = Config::load(Some(f.path()), &env(&[])).unwrap().chunk_store
        else {
            panic!("not s3")
        };
        assert_eq!(s3.secret_access_key, "from a file");

        let f = file(&format!(
            "{S3_FILE}s3_secret_access_key_file = \"/nonexistent\"\n"
        ));
        let err = Config::load(Some(f.path()), &env(&[])).unwrap_err();
        assert_eq!(err.setting, "s3_secret_access_key_file");
    }

    #[test]
    fn a_bucket_setting_missing() {
        let f = file(
            "chunk_store = \"s3\"\ns3_endpoint = \"https://e.example\"\ns3_access_key_id = \"k\"\n",
        );
        let err = Config::load(
            Some(f.path()),
            &env(&[("KLENBA_S3_SECRET_ACCESS_KEY", "s")]),
        )
        .unwrap_err();
        assert_eq!(err.setting, "s3_bucket");
        assert!(
            err.to_string()
                .contains("required when chunk_store is `s3`"),
            "{err}"
        );

        let f = file(S3_FILE);
        let err = Config::load(Some(f.path()), &env(&[])).unwrap_err();
        assert_eq!(
            err.setting, "s3_secret_access_key_file",
            "no secret anywhere"
        );
    }

    #[test]
    fn a_secret_in_the_config_file() {
        let f = file(&format!("{S3_FILE}s3_secret_access_key = \"oops\"\n"));
        let err = Config::load(Some(f.path()), &env(&[])).unwrap_err();
        assert_eq!(err.setting, "s3_secret_access_key");
        assert!(
            err.to_string().contains("KLENBA_S3_SECRET_ACCESS_KEY"),
            "{err}"
        );
    }

    #[test]
    fn a_backup_key_from_the_environment_or_a_file() {
        let key = BackupKey::random();
        let with_bucket = |extra: &[(&str, &str)]| {
            let mut pairs = vec![
                ("KLENBA_CHUNK_STORE", "s3"),
                ("KLENBA_S3_ENDPOINT", "https://e.example"),
                ("KLENBA_S3_BUCKET", "b"),
                ("KLENBA_S3_ACCESS_KEY_ID", "k"),
                ("KLENBA_S3_SECRET_ACCESS_KEY", "s"),
            ];
            pairs.extend_from_slice(extra);
            env(&pairs)
        };
        let hex = key.to_hex();
        assert_eq!(
            Config::load(None, &with_bucket(&[])).unwrap().backup_key,
            None
        );
        let config = Config::load(None, &with_bucket(&[("KLENBA_BACKUP_KEY", &hex)])).unwrap();
        assert_eq!(config.backup_key, Some(key.clone()));
        assert!(!format!("{config:?}").contains(&hex), "never printed");

        let key_file = file(&format!("{hex}\n"));
        let path = key_file.path().display().to_string();
        let from_env = Config::load(None, &with_bucket(&[("KLENBA_BACKUP_KEY_FILE", &path)]));
        assert_eq!(from_env.unwrap().backup_key, Some(key.clone()));
        let f = file(&format!("{S3_FILE}backup_key_file = \"{path}\"\n"));
        let from_file = Config::load(
            Some(f.path()),
            &env(&[("KLENBA_S3_SECRET_ACCESS_KEY", "s")]),
        );
        assert_eq!(from_file.unwrap().backup_key, Some(key));
    }

    #[test]
    fn a_malformed_backup_key() {
        let with_bucket = |extra: (&str, &str)| {
            Config::load(
                None,
                &env(&[
                    ("KLENBA_CHUNK_STORE", "s3"),
                    ("KLENBA_S3_ENDPOINT", "https://e.example"),
                    ("KLENBA_S3_BUCKET", "b"),
                    ("KLENBA_S3_ACCESS_KEY_ID", "k"),
                    ("KLENBA_S3_SECRET_ACCESS_KEY", "s"),
                    extra,
                ]),
            )
        };
        let short = file("abc123\n");
        let path = short.path().display().to_string();
        let err = with_bucket(("KLENBA_BACKUP_KEY_FILE", &path)).unwrap_err();
        assert_eq!(err.setting, "backup_key_file");
        assert!(err.to_string().contains("64 hexadecimal digits"), "{err}");
        let err = with_bucket(("KLENBA_BACKUP_KEY_FILE", "/nonexistent")).unwrap_err();
        assert_eq!(err.setting, "backup_key_file");
        let err = with_bucket(("KLENBA_BACKUP_KEY", "not a key")).unwrap_err();
        assert_eq!(err.setting, "backup_key");
    }

    #[test]
    fn a_backup_key_in_the_config_file() {
        let f = file(&format!(
            "{S3_FILE}backup_key = \"{}\"\n",
            BackupKey::random().to_hex()
        ));
        let err = Config::load(
            Some(f.path()),
            &env(&[("KLENBA_S3_SECRET_ACCESS_KEY", "s")]),
        )
        .unwrap_err();
        assert_eq!(err.setting, "backup_key");
        assert!(err.to_string().contains("KLENBA_BACKUP_KEY"), "{err}");
        assert!(err.to_string().contains("backup_key_file"), "{err}");
    }

    #[test]
    fn a_backup_key_without_a_bucket() {
        let hex = BackupKey::random().to_hex();
        let err = Config::load(None, &env(&[("KLENBA_BACKUP_KEY", &hex)])).unwrap_err();
        assert_eq!(err.setting, "backup_key");
        assert!(err.to_string().contains("chunk_store = `s3`"), "{err}");
        let key_file = file(&hex);
        let f = file(&format!(
            "backup_key_file = \"{}\"\n",
            key_file.path().display()
        ));
        let err = Config::load(Some(f.path()), &env(&[])).unwrap_err();
        assert_eq!(err.setting, "backup_key_file");
    }

    #[test]
    fn endpoints_and_stores() {
        let with = |endpoint: &str| {
            Config::load(
                None,
                &env(&[
                    ("KLENBA_CHUNK_STORE", "s3"),
                    ("KLENBA_S3_ENDPOINT", endpoint),
                    ("KLENBA_S3_BUCKET", "b"),
                    ("KLENBA_S3_ACCESS_KEY_ID", "k"),
                    ("KLENBA_S3_SECRET_ACCESS_KEY", "s"),
                ]),
            )
        };
        for ok in [
            "https://files.example",
            "http://localhost:9000",
            "http://127.0.0.1:9000",
            "http://[::1]:9000",
        ] {
            assert!(with(ok).is_ok(), "{ok}");
        }
        for bad in [
            "http://files.example",
            "files.example",
            "ftp://files.example",
        ] {
            assert_eq!(with(bad).unwrap_err().setting, "s3_endpoint", "{bad}");
        }
        let err = Config::load(None, &env(&[("KLENBA_CHUNK_STORE", "tape")])).unwrap_err();
        assert_eq!(err.setting, "chunk_store");
    }
}
