//! Jobs this agent has started, kept on disk so a restart never prints a
//! controlled copy twice. A job the server still lists after a restart is
//! reported as failed instead (someone checks the printer and prints again).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// How long a finished entry is kept: long after any job could still be listed.
const KEEP_SECONDS: u64 = 14 * 24 * 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    /// Fetched and being sent to the printer.
    Started,
    /// Reported to Doc Chain as sent, printed or failed.
    Reported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    stage: Stage,
    at: u64,
}

pub struct Handled {
    path: PathBuf,
    jobs: BTreeMap<String, Entry>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Handled {
    /// Opens `handled-jobs.json` in the state directory (an unreadable file starts empty, with a warning).
    pub fn open(state_dir: &Path) -> Self {
        let path = state_dir.join("handled-jobs.json");
        let jobs = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                tracing::warn!(
                    "{} is not readable ({e}); starting with no handled jobs",
                    path.display()
                );
                BTreeMap::new()
            }),
            Err(_) => BTreeMap::new(),
        };
        let mut handled = Self { path, jobs };
        let cutoff = now().saturating_sub(KEEP_SECONDS);
        handled.jobs.retain(|_, entry| entry.at >= cutoff);
        handled
    }

    pub fn stage(&self, job_id: &str) -> Option<Stage> {
        self.jobs.get(job_id).map(|e| e.stage)
    }

    /// Records the stage and writes the file before returning (so it is on
    /// disk before anything reaches the printer).
    pub fn set(&mut self, job_id: &str, stage: Stage) -> std::io::Result<()> {
        self.jobs
            .insert(job_id.to_owned(), Entry { stage, at: now() });
        self.write()
    }

    /// Forgets a job that never reached the printer (another copy of the agent took it).
    pub fn forget(&mut self, job_id: &str) -> std::io::Result<()> {
        if self.jobs.remove(job_id).is_some() {
            self.write()?;
        }
        Ok(())
    }

    fn write(&self) -> std::io::Result<()> {
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(
            &tmp,
            serde_json::to_vec_pretty(&self.jobs).map_err(std::io::Error::other)?,
        )?;
        std::fs::rename(&tmp, &self.path)
    }
}

/// This running copy's name, kept in `instance-id` in the state directory and
/// made the first time. Doc Chain gives each job to one instance, so two copies
/// running with the same key do not both print it. Never fails: an unwritable
/// folder gives an ID for this run only, with a warning.
pub fn instance_id(state_dir: &Path) -> String {
    let path = state_dir.join("instance-id");
    if let Ok(saved) = std::fs::read_to_string(&path) {
        let saved = saved.trim();
        if valid_instance(saved) {
            return saved.to_owned();
        }
    }
    let id = new_instance_id();
    if let Err(e) = std::fs::write(&path, format!("{id}\n")) {
        tracing::warn!("Could not save {}: {e}", path.display());
    }
    id
}

fn valid_instance(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// 128 random bits as hex, from the standard library's per-process hash keys.
fn new_instance_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let half = |salt: u64| {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u64(salt);
        hasher.write_u128(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        );
        hasher.write_u32(std::process::id());
        hasher.finish()
    };
    format!("{:016x}{:016x}", half(1), half(2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_reopening() {
        let dir = std::env::temp_dir().join(format!("docchain-handled-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut handled = Handled::open(&dir);
        assert_eq!(handled.stage("job-1"), None);
        handled.set("job-1", Stage::Started).unwrap();
        handled.set("job-2", Stage::Reported).unwrap();
        let reopened = Handled::open(&dir);
        assert_eq!(reopened.stage("job-1"), Some(Stage::Started));
        assert_eq!(reopened.stage("job-2"), Some(Stage::Reported));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn forgets_a_job() {
        let dir = std::env::temp_dir().join(format!("docchain-forget-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut handled = Handled::open(&dir);
        handled.set("job-1", Stage::Started).unwrap();
        handled.forget("job-1").unwrap();
        assert_eq!(Handled::open(&dir).stage("job-1"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn keeps_its_instance_id() {
        let dir = std::env::temp_dir().join(format!("docchain-instance-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = instance_id(&dir);
        assert!(valid_instance(&first), "{first}");
        assert_eq!(first.len(), 32);
        assert_eq!(instance_id(&dir), first);
        std::fs::write(dir.join("instance-id"), "not valid!").unwrap();
        assert_ne!(instance_id(&dir), first);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
