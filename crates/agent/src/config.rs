//! The agent's configuration: a JSON file, compatible with the TypeScript
//! agent's `agent.json`. The API key may come from the file or, better, from the
//! `DOCCHAIN_AGENT_KEY` environment variable.

use std::path::{Path, PathBuf};

use docchain_protocol::{PrinterConnection, Validate};
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct File {
    api_url: String,
    key: Option<String>,
    #[serde(default = "default_state_dir")]
    state_dir: PathBuf,
    #[serde(default)]
    printers: Vec<PrinterConfig>,
    #[serde(default = "default_watch_minutes")]
    watch_minutes: u32,
    #[serde(default = "default_user_name")]
    user_name: String,
    pdfium_dir: Option<PathBuf>,
    #[serde(default)]
    discover_queues: bool,
}

fn default_state_dir() -> PathBuf {
    PathBuf::from("./state")
}
fn default_watch_minutes() -> u32 {
    30
}
fn default_user_name() -> String {
    "Doc Chain".into()
}

/// A printer the agent reaches. Name it the same on Doc Chain's Printers screen.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrinterConfig {
    pub name: String,
    pub connection: PrinterConnection,
    /// For `ipps://` printers with a self-signed certificate (most of them).
    #[serde(default)]
    pub accept_invalid_certs: bool,
    /// Print raster pages in color when the printer has it (default grayscale).
    #[serde(default)]
    pub color: bool,
}

#[derive(Debug, Clone)]
pub struct Config {
    /// The Doc Chain API, without a trailing slash (e.g. https://docchain.example.com/api).
    pub api_url: String,
    pub key: String,
    pub state_dir: PathBuf,
    pub printers: Vec<PrinterConfig>,
    pub watch_minutes: u32,
    pub user_name: String,
    /// Where pdfium.dll is; by default beside the executable.
    pub pdfium_dir: Option<PathBuf>,
    /// Also report every printer installed on this computer, so they can be
    /// added in Doc Chain without listing them here.
    pub discover_queues: bool,
}

impl Config {
    /// The local settings for a connection the server names in a job, if configured.
    pub fn printer(&self, connection: &PrinterConnection) -> Option<&PrinterConfig> {
        self.printers.iter().find(|p| &p.connection == connection)
    }
}

/// Environment overrides, passed in so tests need not touch the process environment.
#[derive(Debug, Default, Clone)]
pub struct Env {
    pub key: Option<String>,
    pub state_dir: Option<String>,
}

impl Env {
    pub fn from_process() -> Self {
        Self {
            key: std::env::var("DOCCHAIN_AGENT_KEY").ok(),
            state_dir: std::env::var("PRINT_AGENT_STATE_DIR").ok(),
        }
    }
}

pub fn parse(text: &str, env: &Env) -> Result<Config, String> {
    let file: File =
        serde_json::from_str(text).map_err(|e| format!("The configuration is not valid: {e}"))?;
    let api_url = file.api_url.trim_end_matches('/').to_owned();
    if !(api_url.starts_with("https://") || api_url.starts_with("http://")) {
        return Err("The configuration is not valid: apiUrl is an http:// or https:// URL".into());
    }
    let key = env
        .key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(str::to_owned)
        .or(file.key);
    let Some(key) = key.filter(|k| k.starts_with("dck_")) else {
        return Err(
            "Give the agent's API key (dck_...) in DOCCHAIN_AGENT_KEY or the configuration".into(),
        );
    };
    if file.printers.len() > 500 {
        return Err("The configuration is not valid: at most 500 printers".into());
    }
    for printer in &file.printers {
        if printer.name.is_empty() || printer.name.chars().count() > 200 {
            return Err(
                "The configuration is not valid: each printer has a name of 1 to 200 characters"
                    .into(),
            );
        }
        printer.connection.validate().map_err(|e| {
            format!(
                "The configuration is not valid: printer {:?}: {e}",
                printer.name
            )
        })?;
    }
    if !(1..=1440).contains(&file.watch_minutes) {
        return Err("The configuration is not valid: watchMinutes is 1 to 1440".into());
    }
    if file.user_name.is_empty() || file.user_name.chars().count() > 100 {
        return Err("The configuration is not valid: userName is 1 to 100 characters".into());
    }
    let state_dir = env
        .state_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or(file.state_dir);
    Ok(Config {
        api_url,
        key,
        state_dir,
        printers: file.printers,
        watch_minutes: file.watch_minutes,
        user_name: file.user_name,
        pdfium_dir: file.pdfium_dir,
        discover_queues: file.discover_queues,
    })
}

pub fn load(path: &Path, env: &Env) -> Result<Config, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    parse(&text, env)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str =
        r#"{ "apiUrl": "https://docchain.example.com/api/", "key": "dck_abc_def" }"#;

    #[test]
    fn defaults_and_trailing_slash() {
        let config = parse(MINIMAL, &Env::default()).unwrap();
        assert_eq!(config.api_url, "https://docchain.example.com/api");
        assert_eq!(config.state_dir, PathBuf::from("./state"));
        assert_eq!(
            (config.watch_minutes, config.user_name.as_str()),
            (30, "Doc Chain")
        );
        assert!(config.printers.is_empty());
    }

    #[test]
    fn environment_overrides_key_and_state() {
        let env = Env {
            key: Some(" dck_env_key ".into()),
            state_dir: Some("C:/agent".into()),
        };
        let config = parse(MINIMAL, &env).unwrap();
        assert_eq!(config.key, "dck_env_key");
        assert_eq!(config.state_dir, PathBuf::from("C:/agent"));
    }

    #[test]
    fn reads_the_typescript_agents_file() {
        let text = r#"{
          "apiUrl": "http://localhost:3001",
          "printers": [
            { "name": "Line 3 HP", "connection": { "kind": "ipp", "uri": "ipp://10.0.4.21/ipp/print" } },
            { "name": "QC lab", "connection": { "kind": "queue", "name": "QC_Lab" }, "color": true }
          ],
          "discoverQueues": true,
          "watchMinutes": 10
        }"#;
        let config = parse(
            text,
            &Env {
                key: Some("dck_x_y".into()),
                ..Env::default()
            },
        )
        .unwrap();
        assert_eq!(config.printers.len(), 2);
        assert!(config.printers[1].color);
        assert!(config.discover_queues);
        let found = config
            .printer(&PrinterConnection::Ipp {
                uri: "ipp://10.0.4.21/ipp/print".into(),
            })
            .unwrap();
        assert_eq!(found.name, "Line 3 HP");
    }

    #[test]
    fn refusals() {
        let no_key = r#"{ "apiUrl": "https://x" }"#;
        assert!(
            parse(no_key, &Env::default())
                .unwrap_err()
                .contains("API key")
        );
        let bad_uri = r#"{ "apiUrl": "https://x", "key": "dck_a_b", "printers": [{ "name": "P", "connection": { "kind": "ipp", "uri": "http://p" } }] }"#;
        assert!(
            parse(bad_uri, &Env::default())
                .unwrap_err()
                .contains("ipp://")
        );
        let bad_url = r#"{ "apiUrl": "docchain.example.com", "key": "dck_a_b" }"#;
        assert!(parse(bad_url, &Env::default()).is_err());
    }
}
