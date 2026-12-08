//! The agent's loop: report printers every two minutes (also the heartbeat),
//! long-poll for jobs, print each one, and report how it went.

use std::sync::Arc;
use std::time::{Duration, Instant};

use docchain_protocol::{AgentJob, JobContent, JobMode, ReportPrinters, Status, StatusReport};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, watch};
use tokio::task::JoinSet;

use crate::client::{ApiClient, ApiError};
use crate::config::Config;
use crate::printing::{Outcome, Printing, Sent, discover_queues};
use crate::state::{Handled, Stage};
use crate::status::Board;
use crate::time::now_iso;

pub const AGENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const REPORT_EVERY: Duration = Duration::from_secs(120);
/// The long poll's wait, within the server's 25-second limit.
const WAIT_SECONDS: u32 = 25;

pub const E2E_NOT_YET: &str = "This organization uses end-to-end encryption, which this version of the print agent \
    cannot print yet; use the Docker print agent for its printers";
const KEY_HINT: &str = "Check the agent's key: it may have been revoked, or belong to something other than a print agent";
const UPDATE_HINT: &str = "Doc Chain speaks another protocol version: update the print agent";
const RESTARTED: &str = "The print agent stopped while sending this job to the printer. Check the printer, \
    then print again if no copies came out";

/// Why a job's copies could not be fetched.
enum Fetch {
    /// Canceled or finished meanwhile: nothing to report.
    Gone,
    /// Another copy of this agent, with the same key, took it: nothing to report.
    Claimed,
    /// Report the job failed, saying why.
    Failed(String),
}

impl From<ApiError> for Fetch {
    fn from(error: ApiError) -> Self {
        if error.status() == Some(404) {
            Self::Gone
        } else if error.is_claimed() {
            Self::Claimed
        } else {
            Self::Failed(error.to_string())
        }
    }
}

pub struct Agent {
    config: Config,
    api: ApiClient,
    printing: Printing,
    handled: Mutex<Handled>,
    /// How often a sent job is checked for completion.
    watch_every: Duration,
    board: Arc<Board>,
}

impl Agent {
    pub fn new(
        config: Config,
        api: ApiClient,
        printing: Printing,
        watch_every: Duration,
    ) -> Arc<Self> {
        Self::with_board(config, api, printing, watch_every, Arc::new(Board::new()))
    }

    /// Like [`Agent::new`], keeping its status on `board` (the service's, which
    /// outlives one agent).
    pub fn with_board(
        config: Config,
        api: ApiClient,
        printing: Printing,
        watch_every: Duration,
        board: Arc<Board>,
    ) -> Arc<Self> {
        let handled = Mutex::new(Handled::open(&config.state_dir));
        board.starting(&config.api_url);
        Arc::new(Self {
            config,
            api,
            printing,
            handled,
            watch_every,
            board,
        })
    }

    pub fn board(&self) -> &Arc<Board> {
        &self.board
    }

    /// Runs until `stop` turns true. Watches of sent jobs are dropped on stop
    /// (their jobs stay "sent" in Doc Chain).
    pub async fn run(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        let mut watches = JoinSet::new();
        let mut last_report: Option<Instant> = None;
        let mut backoff = Duration::ZERO;
        let mut checked_mode = false;
        while !*stop.borrow() {
            let step = async {
                if !checked_mode {
                    if let Ok(keyring) = self.api.keyring().await
                        && keyring.mode == JobMode::E2e
                    {
                        tracing::warn!("{E2E_NOT_YET}");
                    }
                    checked_mode = true;
                }
                if last_report.is_none_or(|at| at.elapsed() >= REPORT_EVERY) {
                    self.report_printers().await?;
                    self.board.online();
                    last_report = Some(Instant::now());
                }
                let list = self.api.jobs(WAIT_SECONDS).await?;
                self.board.online();
                for job in &list.jobs {
                    if let Some(sent) = self.process(job).await {
                        let agent = self.clone();
                        let job_id = job.job_id.clone();
                        watches.spawn(async move { agent.watch(&job_id, sent).await });
                    }
                }
                Ok::<_, ApiError>(if list.jobs.is_empty() {
                    list.retry_after
                } else {
                    0
                })
            };
            let pause = tokio::select! {
                result = step => match result {
                    Ok(retry_after) => {
                        backoff = Duration::ZERO;
                        Duration::from_secs(u64::from(retry_after))
                    }
                    Err(error) => {
                        backoff = (backoff * 2).clamp(Duration::from_secs(2), Duration::from_secs(60));
                        tracing::warn!("{error}; trying again in {} s", backoff.as_secs());
                        let hint = match error.status() {
                            Some(401 | 403) => Some(KEY_HINT),
                            Some(426) => Some(UPDATE_HINT),
                            _ => None,
                        };
                        if let Some(hint) = hint {
                            tracing::warn!("{hint}");
                        }
                        self.board.trouble(match hint {
                            Some(hint) => format!("{error}. {hint}"),
                            None => error.to_string(),
                        });
                        backoff
                    }
                },
                _ = stop.changed() => break,
            };
            while watches.try_join_next().is_some() {}
            if !pause.is_zero() {
                tokio::select! {
                    () = tokio::time::sleep(pause) => {}
                    _ = stop.changed() => break,
                }
            }
        }
        if !watches.is_empty() {
            tracing::info!(
                "Leaving {} sent job(s) unwatched; they stay \"sent\" in Doc Chain",
                watches.len()
            );
        }
        watches.abort_all();
    }

    async fn report_printers(&self) -> Result<(), ApiError> {
        let mut printers = Vec::with_capacity(self.config.printers.len());
        for printer in &self.config.printers {
            printers.push(self.printing.describe(printer).await);
        }
        if self.config.discover_queues {
            printers.extend(discover_queues(&self.config.printers).await);
            printers.truncate(500);
        }
        self.board.printers(printers.clone());
        self.api
            .report_printers(&ReportPrinters {
                agent_version: AGENT_VERSION.into(),
                printers,
            })
            .await
    }

    /// Reports a status, trying a few times: losing a report leaves the job stuck.
    async fn tell(
        &self,
        job_id: &str,
        status: Status,
        detail: Option<String>,
        printer_job_id: Option<String>,
    ) -> bool {
        let report = StatusReport {
            status,
            detail: detail.map(|d| d.chars().take(2000).collect()),
            printer_job_id,
            at: now_iso(),
        };
        let label = match status {
            Status::Sent => "sent",
            Status::Printed => "printed",
            Status::Failed => "failed",
        };
        self.board.job(job_id, label, report.detail.clone());
        for attempt in 1..=3 {
            match self.api.report(job_id, &report).await {
                Ok(()) => return true,
                // The job was canceled or finished meanwhile: nothing to tell.
                Err(e) if matches!(e.status(), Some(404 | 409)) => {
                    tracing::info!("Job {job_id}: {e}");
                    return true;
                }
                Err(e) => {
                    tracing::warn!(
                        "Could not report {status:?} for job {job_id} (attempt {attempt}): {e}"
                    );
                    tokio::time::sleep(Duration::from_secs(2 * attempt)).await;
                }
            }
        }
        false
    }

    async fn mark(&self, job_id: &str, stage: Stage) -> bool {
        match self.handled.lock().await.set(job_id, stage) {
            Ok(()) => true,
            Err(e) => {
                tracing::error!("Could not record job {job_id} in the state directory: {e}");
                false
            }
        }
    }

    async fn fail(&self, job_id: &str, detail: String) {
        tracing::warn!("Job {job_id} failed: {detail}");
        if self.tell(job_id, Status::Failed, Some(detail), None).await {
            self.mark(job_id, Stage::Reported).await;
        }
    }

    /// Prints one job. Returns the sent job to watch, if the printer took it.
    pub async fn process(&self, job: &AgentJob) -> Option<Sent> {
        let id = job.job_id.as_str();
        let stage = self.handled.lock().await.stage(id);
        match stage {
            Some(Stage::Reported) => return None,
            Some(Stage::Started) => {
                self.fail(id, RESTARTED.into()).await;
                return None;
            }
            None => {}
        }
        // On disk before anything can reach the printer: never print twice.
        if !self.mark(id, Stage::Started).await {
            return None;
        }
        tracing::info!(
            "Printing job {id} ({} copies, {} pages each)",
            job.copies,
            job.page_count
        );

        let pdf = match self.fetch(id).await {
            Ok(pdf) => pdf,
            Err(Fetch::Gone) => return None,
            Err(Fetch::Claimed) => {
                tracing::warn!(
                    "Job {id} is being printed by another copy of this agent, using the same key; \
                     leaving it. Run one copy per key."
                );
                if let Err(e) = self.handled.lock().await.forget(id) {
                    tracing::error!("Could not update the state directory for job {id}: {e}");
                }
                return None;
            }
            Err(Fetch::Failed(detail)) => {
                self.fail(id, detail).await;
                return None;
            }
        };
        let title = format!("Doc Chain print job {id}");
        match self
            .printing
            .print(
                &job.connection,
                self.config.printer(&job.connection),
                pdf,
                &title,
            )
            .await
        {
            Ok(sent) => {
                tracing::info!("Job {id} is printer job {}, {}", sent.job_id(), sent.how());
                if self.tell(id, Status::Sent, None, Some(sent.job_id())).await {
                    self.mark(id, Stage::Reported).await;
                }
                Some(sent)
            }
            Err(detail) => {
                self.fail(id, detail).await;
                None
            }
        }
    }

    /// The job's stamped copies, checked against the server's hash.
    async fn fetch(&self, id: &str) -> Result<Vec<u8>, Fetch> {
        let content = self.api.content(id).await.map_err(Fetch::from)?;
        let (pdf_path, sha256) = match content {
            JobContent::Managed {
                pdf_path, sha256, ..
            } => (pdf_path, sha256),
            JobContent::E2e { .. } => return Err(Fetch::Failed(E2E_NOT_YET.into())),
        };
        let pdf = self.api.bytes(&pdf_path).await.map_err(Fetch::from)?;
        if hex::encode(Sha256::digest(&pdf)) != sha256 {
            return Err(Fetch::Failed(
                "The copies did not match the server's hash; nothing was printed".into(),
            ));
        }
        Ok(pdf)
    }

    /// Follows a sent job until the printer finishes or fails it, or the watch runs out.
    pub async fn watch(&self, job_id: &str, sent: Sent) {
        let deadline =
            Instant::now() + Duration::from_secs(u64::from(self.config.watch_minutes) * 60);
        while Instant::now() < deadline {
            match self.printing.check(&sent).await {
                Ok(Outcome::Printed) => {
                    tracing::info!("Job {job_id} printed");
                    self.tell(job_id, Status::Printed, None, None).await;
                    return;
                }
                Ok(Outcome::Failed(detail)) => {
                    tracing::warn!("Job {job_id} failed at the printer: {detail}");
                    self.tell(job_id, Status::Failed, Some(detail), None).await;
                    return;
                }
                Ok(Outcome::Pending) => {}
                Err(e) => tracing::warn!("Could not check job {job_id}: {e}"),
            }
            tokio::time::sleep(self.watch_every).await;
        }
        tracing::warn!(
            "Job {job_id} was sent but not seen to finish within {} minutes",
            self.config.watch_minutes
        );
    }
}
