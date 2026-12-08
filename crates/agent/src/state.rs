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
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(
            &tmp,
            serde_json::to_vec_pretty(&self.jobs).map_err(std::io::Error::other)?,
        )?;
        std::fs::rename(&tmp, &self.path)
    }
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
}
