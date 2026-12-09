//! The service's settings folder, `%ProgramData%\DocChain\PrintAgent`:
//!
//! - `agent.json`: the settings, without the key
//! - `key.dpapi`: the key, encrypted with DPAPI (machine scope)
//! - `state\`: the jobs this agent has started (see `state.rs`)
//! - `logs\`: daily log files
//!
//! Only SYSTEM, Administrators and the service's account (LOCAL SERVICE)
//! may open the folder: DPAPI keeps the key off other computers, the
//! permissions keep it from other users of this one.

use std::path::{Path, PathBuf};

use docchain_ipc::Settings;

use crate::config::{self, Config, Env};

pub struct Store {
    dir: PathBuf,
    /// Lock the folder down (the machine folder; not a test's temp folder).
    restrict: bool,
}

impl Store {
    /// `%ProgramData%\DocChain\PrintAgent`.
    pub fn machine() -> Self {
        let base = std::env::var_os("ProgramData")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        Self {
            dir: base.join("DocChain").join("PrintAgent"),
            restrict: true,
        }
    }

    /// A folder of one's choosing, left with its permissions (development, tests).
    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            restrict: false,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
    pub fn state_dir(&self) -> PathBuf {
        self.dir.join("state")
    }
    pub fn logs_dir(&self) -> PathBuf {
        self.dir.join("logs")
    }
    fn settings_path(&self) -> PathBuf {
        self.dir.join("agent.json")
    }
    fn key_path(&self) -> PathBuf {
        self.dir.join("key.dpapi")
    }

    /// Creates the folders and, for the machine folder, sets its permissions.
    pub fn prepare(&self) -> Result<(), String> {
        for dir in [self.dir.clone(), self.state_dir(), self.logs_dir()] {
            std::fs::create_dir_all(&dir)
                .map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
        }
        #[cfg(windows)]
        if self.restrict {
            docchain_winsys::restrict_folder(&self.dir).map_err(|e| {
                format!(
                    "Could not set the permissions of {}: {e}",
                    self.dir.display()
                )
            })?;
        }
        Ok(())
    }

    /// The saved settings; `None` before the first setup.
    pub fn settings(&self) -> Result<Option<Settings>, String> {
        let path = self.settings_path();
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text)
                .map(Some)
                .map_err(|e| format!("{} is not valid: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("Could not read {}: {e}", path.display())),
        }
    }

    /// The saved key; `None` before the first setup.
    pub fn key(&self) -> Result<Option<String>, String> {
        let path = self.key_path();
        let sealed = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("Could not read {}: {e}", path.display())),
        };
        let plain = unseal(&sealed)
            .map_err(|e| format!("Could not decrypt the key in {}: {e}", path.display()))?;
        String::from_utf8(plain)
            .map(Some)
            .map_err(|_| format!("{} does not hold a key", path.display()))
    }

    /// Checks and saves settings, and the key when one is given (the saved
    /// key is kept otherwise). Nothing is written if the check fails.
    pub fn save(&self, settings: &Settings, key: Option<&str>) -> Result<(), String> {
        let key = match key.map(str::trim).filter(|k| !k.is_empty()) {
            Some(key) => key.to_owned(),
            None => self.key()?.ok_or("Give the agent's key (dck_...)")?,
        };
        check(settings, &key)?;
        self.prepare()?;
        let json = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
        write_atomically(&self.settings_path(), json.as_bytes())?;
        let sealed = seal(key.as_bytes()).map_err(|e| format!("Could not encrypt the key: {e}"))?;
        write_atomically(&self.key_path(), &sealed)
    }

    /// The agent's configuration from the saved settings; `None` before setup.
    pub fn config(&self, pdfium_dir: Option<PathBuf>) -> Result<Option<Config>, String> {
        let (Some(settings), Some(key)) = (self.settings()?, self.key()?) else {
            return Ok(None);
        };
        let mut config = to_config(&settings, &key, &self.state_dir())?;
        config.pdfium_dir = pdfium_dir;
        Ok(Some(config))
    }
}

/// Validates settings with a key exactly as the agent would load them.
pub fn check(settings: &Settings, key: &str) -> Result<(), String> {
    to_config(settings, key, Path::new(".")).map(|_| ())
}

fn to_config(settings: &Settings, key: &str, state_dir: &Path) -> Result<Config, String> {
    let json = serde_json::to_string(settings).map_err(|e| e.to_string())?;
    config::parse(
        &json,
        &Env {
            key: Some(key.to_owned()),
            state_dir: Some(state_dir.to_string_lossy().into_owned()),
        },
    )
}

fn write_atomically(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, bytes)
        .and_then(|()| std::fs::rename(&temp, path))
        .map_err(|e| format!("Could not write {}: {e}", path.display()))
}

#[cfg(windows)]
fn seal(data: &[u8]) -> Result<Vec<u8>, String> {
    docchain_winsys::protect(data).map_err(|e| e.to_string())
}
#[cfg(windows)]
fn unseal(data: &[u8]) -> Result<Vec<u8>, String> {
    docchain_winsys::unprotect(data).map_err(|e| e.to_string())
}
#[cfg(not(windows))]
fn seal(_: &[u8]) -> Result<Vec<u8>, String> {
    Err("keeping the key works only on Windows in this version".into())
}
#[cfg(not(windows))]
fn unseal(_: &[u8]) -> Result<Vec<u8>, String> {
    Err("keeping the key works only on Windows in this version".into())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use docchain_ipc::PrinterSettings;
    use docchain_protocol::PrinterConnection;

    const KEY: &str = "dck_abcdefghijkl_secret";

    fn temp() -> Store {
        let dir = std::env::temp_dir().join(format!("docchain-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Store::at(dir)
    }

    fn settings() -> Settings {
        Settings {
            api_url: "https://dc.example.com/api".into(),
            printers: vec![PrinterSettings {
                name: "Shipping".into(),
                connection: PrinterConnection::Queue {
                    name: "Brother".into(),
                },
                accept_invalid_certs: false,
                color: false,
            }],
            discover_queues: false,
            watch_minutes: 30,
            user_name: "Doc Chain".into(),
            auto_update: true,
        }
    }

    #[test]
    fn saves_settings_and_an_encrypted_key() {
        let store = temp();
        assert_eq!(store.config(None).unwrap().map(|c| c.key), None);
        assert!(store.save(&settings(), None).unwrap_err().contains("key"));

        store.save(&settings(), Some(KEY)).unwrap();
        let on_disk = std::fs::read(store.dir().join("key.dpapi")).unwrap();
        assert!(!on_disk.windows(KEY.len()).any(|w| w == KEY.as_bytes()));
        assert!(
            !std::fs::read_to_string(store.dir().join("agent.json"))
                .unwrap()
                .contains("dck_")
        );

        // A later save without a key keeps the saved one.
        let mut changed = settings();
        changed.discover_queues = true;
        store.save(&changed, None).unwrap();
        let config = store.config(None).unwrap().unwrap();
        assert_eq!(config.key, KEY);
        assert!(config.discover_queues);
        assert_eq!(config.state_dir, store.state_dir());

        // Bad settings change nothing.
        let mut bad = settings();
        bad.api_url = "ftp://nope".into();
        assert!(store.save(&bad, None).is_err());
        assert!(store.settings().unwrap().unwrap().discover_queues);
        let _ = std::fs::remove_dir_all(store.dir());
    }
}
