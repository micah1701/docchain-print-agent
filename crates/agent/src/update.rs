//! Signed updates (see `docchain-update` for the statement and signature).
//!
//! The service runs as LOCAL SERVICE and cannot install software, so updates
//! are installed by a scheduled task that runs `update run` as SYSTEM, daily
//! and shortly after Windows starts. That process trusts nothing it is told:
//! it fetches the statement and signature from Doc Chain
//! (`<apiUrl>/downloads/print-agent/update.json` and `.sig`), checks them
//! against the public key built into this executable, downloads the installer
//! only if the version is newer, checks its size and SHA-256, and only then
//! starts `msiexec` on it. What it did is kept in `state\update.json`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use docchain_update::{Statement, UpdateError};
use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::agent::AGENT_VERSION;
use crate::store::Store;

/// The update-signing public key, base64. A build may set
/// `DOCCHAIN_UPDATE_PUBLIC_KEY` (for testing updates with a throwaway key);
/// otherwise `update-key.pub` at the repository root. "none" turns updates off.
const PUBLIC_KEY: &str = match option_env!("DOCCHAIN_UPDATE_PUBLIC_KEY") {
    Some(key) => key,
    None => include_str!("../../../update-key.pub"),
};

/// The key this build trusts; None when it was built without one.
pub fn public_key() -> Option<VerifyingKey> {
    let key = PUBLIC_KEY.trim().trim_start_matches('\u{feff}').trim();
    (key != "none")
        .then(|| docchain_update::public_key(key).ok())
        .flatten()
}

const MAX_INSTALLER_BYTES: u64 = 512 * 1024 * 1024;

/// What the last check found, for `update status`, the tray and the log.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    pub checked_at: Option<String>,
    /// The version that checked.
    pub current: String,
    /// A newer, signed version, if one was found.
    pub available: Option<String>,
    /// The version whose installer was started, and when.
    pub installing: Option<String>,
    pub installing_at: Option<String>,
    pub error: Option<String>,
}

pub fn read_status(store: &Store) -> Option<UpdateStatus> {
    let text = std::fs::read_to_string(store.state_dir().join("update.json")).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_status(store: &Store, status: &UpdateStatus) {
    let path = store.state_dir().join("update.json");
    if let Ok(json) = serde_json::to_string_pretty(status) {
        let _ = std::fs::write(path, json);
    }
}

/// Where the update files are served, under the API's address.
fn base_url(api_url: &str) -> String {
    format!("{}/downloads/print-agent/", api_url.trim_end_matches('/'))
}

fn http() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(600))
        .user_agent(concat!("docchain-print-agent/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())
}

/// The signed statement of the latest release, if Doc Chain offers one.
pub async fn latest(api_url: &str, key: &VerifyingKey) -> Result<Option<Statement>, String> {
    let http = http()?;
    let base = base_url(api_url);
    let statement = http
        .get(format!("{base}update.json"))
        .send()
        .await
        .map_err(|e| format!("Could not reach Doc Chain for updates: {e}"))?;
    if statement.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !statement.status().is_success() {
        return Err(format!(
            "Doc Chain answered {} for the update statement",
            statement.status()
        ));
    }
    let statement = statement.bytes().await.map_err(|e| e.to_string())?;
    let signature = http
        .get(format!("{base}update.json.sig"))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| format!("Could not fetch the update signature: {e}"))?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    docchain_update::verify(&statement, &signature, key)
        .map(Some)
        .map_err(|e: UpdateError| e.to_string())
}

/// Downloads the statement's installer into `dir` and checks its size and
/// SHA-256; the file is removed if they do not match.
pub async fn download(api_url: &str, statement: &Statement, dir: &Path) -> Result<PathBuf, String> {
    if statement.size > MAX_INSTALLER_BYTES {
        return Err(format!(
            "The installer is {} bytes, more than an installer should be",
            statement.size
        ));
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    let path = dir.join(&statement.file);
    let mut response = http()?
        .get(format!("{}{}", base_url(api_url), statement.file))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| format!("Could not download {}: {e}", statement.file))?;
    let mut bytes = Vec::with_capacity(statement.size as usize);
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() as u64 > statement.size {
            return Err(format!("{} is larger than the signed size", statement.file));
        }
    }
    if bytes.len() as u64 != statement.size {
        return Err(format!(
            "{} is {} bytes, not the signed {}",
            statement.file,
            bytes.len(),
            statement.size
        ));
    }
    let sha256 = hex::encode(Sha256::digest(&bytes));
    if !sha256.eq_ignore_ascii_case(&statement.sha256) {
        return Err(format!(
            "{} does not have the signed SHA-256",
            statement.file
        ));
    }
    std::fs::write(&path, &bytes).map_err(|e| format!("Could not save {}: {e}", path.display()))?;
    Ok(path)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// This build has no update key.
    NoKey,
    /// The agent is not set up, so there is no Doc Chain to ask.
    NotSetUp,
    UpToDate,
    /// A newer version exists; automatic updates are off.
    Available(String),
    /// Its installer was started.
    Installing(String),
}

/// Checks for a signed, newer version and, if automatic updates are on (or
/// `force`), downloads, checks and starts its installer.
pub async fn run(store: &Store, install: bool, force: bool) -> Result<Outcome, String> {
    let Some(key) = public_key() else {
        return Ok(Outcome::NoKey);
    };
    let Some(settings) = store.settings()? else {
        return Ok(Outcome::NotSetUp);
    };
    let mut status = read_status(store).unwrap_or_default();
    status.current = AGENT_VERSION.into();
    status.checked_at = Some(crate::time::now_iso());
    status.error = None;

    let result = async {
        let latest = latest(&settings.api_url, &key).await?;
        let newer = latest.filter(|s| docchain_update::is_newer(&s.version, AGENT_VERSION));
        let Some(statement) = newer else {
            return Ok(Outcome::UpToDate);
        };
        if !install || !(settings.auto_update || force) {
            return Ok(Outcome::Available(statement.version));
        }
        let msi = download(
            &settings.api_url,
            &statement,
            &store.state_dir().join("updates"),
        )
        .await?;
        let log = store
            .logs_dir()
            .join(format!("update-{}.log", statement.version));
        start_installer(&msi, &log)?;
        Ok::<_, String>(Outcome::Installing(statement.version))
    }
    .await;

    match &result {
        Ok(Outcome::Available(version)) => status.available = Some(version.clone()),
        Ok(Outcome::Installing(version)) => {
            status.available = Some(version.clone());
            status.installing = Some(version.clone());
            status.installing_at = status.checked_at.clone();
        }
        Ok(_) => status.available = None,
        Err(error) => status.error = Some(error.clone()),
    }
    write_status(store, &status);
    result
}

/// Starts `msiexec` on a checked installer, quietly, and returns: the
/// installer stops the service, replaces this executable and starts it again.
#[cfg(windows)]
fn start_installer(msi: &Path, log: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    let system = std::env::var_os("SystemRoot").ok_or("SystemRoot is not set")?;
    let start = |flags| {
        std::process::Command::new(Path::new(&system).join(r"System32\msiexec.exe"))
            .arg("/i")
            .arg(msi)
            .args(["/qn", "/norestart", "/l*v"])
            .arg(log)
            .creation_flags(flags)
            .spawn()
    };
    // Outside the scheduled task's job, so ending the task does not end the install.
    start(DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB)
        .or_else(|_| start(DETACHED_PROCESS))
        .map(drop)
        .map_err(|e| format!("Could not start the installer: {e}"))
}

#[cfg(not(windows))]
fn start_installer(_msi: &Path, _log: &Path) -> Result<(), String> {
    Err("Installing updates is Windows only, for now".into())
}

/// The scheduled task that runs `update run` as SYSTEM.
pub const TASK_NAME: &str = r"\DocChain\Print agent update";

/// Registers the update task for `exe` (as SYSTEM, from the installer).
#[cfg(windows)]
pub fn register_task(exe: &Path, dir: &Path) -> Result<(), String> {
    let xml = task_xml(exe);
    let file = dir.join("update-task.xml");
    // Task Scheduler reads UTF-16 task files.
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
    std::fs::write(&file, bytes).map_err(|e| format!("Could not write {}: {e}", file.display()))?;
    let result = schtasks(&[
        "/Create",
        "/F",
        "/TN",
        TASK_NAME,
        "/XML",
        &file.to_string_lossy(),
    ]);
    let _ = std::fs::remove_file(&file);
    result
}

#[cfg(windows)]
pub fn unregister_task() -> Result<(), String> {
    schtasks(&["/Delete", "/F", "/TN", TASK_NAME])
}

#[cfg(windows)]
fn schtasks(args: &[&str]) -> Result<(), String> {
    let system = std::env::var_os("SystemRoot").ok_or("SystemRoot is not set")?;
    let output = std::process::Command::new(Path::new(&system).join(r"System32\schtasks.exe"))
        .args(args)
        .output()
        .map_err(|e| format!("Could not run schtasks: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "schtasks failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// Daily at 03:00 (with up to two hours' random delay, so agents do not all
/// ask at once) and 15 minutes after Windows starts; as SYSTEM; at most an
/// hour; skipped while a previous run is still going.
pub fn task_xml(exe: &Path) -> String {
    let exe = xml_escape(&exe.to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Author>Doc Chain</Author>
    <Description>Installs signed updates of the Doc Chain print agent.</Description>
  </RegistrationInfo>
  <Triggers>
    <CalendarTrigger>
      <StartBoundary>2026-01-01T03:00:00</StartBoundary>
      <RandomDelay>PT2H</RandomDelay>
      <ScheduleByDay><DaysInterval>1</DaysInterval></ScheduleByDay>
    </CalendarTrigger>
    <BootTrigger>
      <Delay>PT15M</Delay>
    </BootTrigger>
  </Triggers>
  <Principals>
    <Principal id="System">
      <UserId>S-1-5-18</UserId>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>true</RunOnlyIfNetworkAvailable>
    <ExecutionTimeLimit>PT1H</ExecutionTimeLimit>
    <Enabled>true</Enabled>
  </Settings>
  <Actions Context="System">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>update run</Arguments>
    </Exec>
  </Actions>
</Task>
"#
    )
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_task_runs_this_exe_as_system() {
        let xml = task_xml(Path::new(r"C:\Program Files\Doc & Chain\agent.exe"));
        assert!(xml.contains(r"<Command>C:\Program Files\Doc &amp; Chain\agent.exe</Command>"));
        assert!(xml.contains("<UserId>S-1-5-18</UserId>"));
        assert!(xml.contains("<Arguments>update run</Arguments>"));
    }

    #[test]
    fn update_files_are_under_the_api() {
        assert_eq!(
            base_url("https://docchain.app/api/"),
            "https://docchain.app/api/downloads/print-agent/"
        );
    }
}
