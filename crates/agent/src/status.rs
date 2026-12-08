//! What the agent is doing, kept for the tray app: its state, the printers
//! it last reported and its latest jobs. The service keeps one board across
//! restarts of the agent (after a settings change).

use std::collections::VecDeque;
use std::sync::Mutex;

use docchain_ipc::{AgentState, JobEvent, Status};
use docchain_protocol::AgentPrinter;

use crate::time::now_iso;

const JOBS_KEPT: usize = 50;

pub struct Board {
    inner: Mutex<Inner>,
}

struct Inner {
    state: AgentState,
    problem: Option<String>,
    api_url: Option<String>,
    last_contact: Option<String>,
    printers: Vec<AgentPrinter>,
    jobs: VecDeque<JobEvent>,
}

impl Default for Board {
    fn default() -> Self {
        Self::new()
    }
}

impl Board {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                state: AgentState::NotSetUp,
                problem: None,
                api_url: None,
                last_contact: None,
                printers: Vec::new(),
                jobs: VecDeque::new(),
            }),
        }
    }

    fn with<T>(&self, f: impl FnOnce(&mut Inner) -> T) -> T {
        f(&mut self.inner.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn set(&self, state: AgentState, problem: Option<String>) {
        self.with(|i| {
            i.state = state;
            i.problem = problem;
        });
    }

    pub fn starting(&self, api_url: &str) {
        self.with(|i| {
            i.state = AgentState::Starting;
            i.problem = None;
            i.api_url = Some(api_url.to_owned());
        });
    }

    /// Doc Chain answered.
    pub fn online(&self) {
        self.with(|i| {
            i.state = AgentState::Online;
            i.problem = None;
            i.last_contact = Some(now_iso());
        });
    }

    pub fn trouble(&self, problem: String) {
        self.set(AgentState::Trouble, Some(problem));
    }

    pub fn printers(&self, printers: Vec<AgentPrinter>) {
        self.with(|i| i.printers = printers);
    }

    pub fn job(&self, job_id: &str, status: &str, detail: Option<String>) {
        self.with(|i| {
            i.jobs.push_front(JobEvent {
                job_id: job_id.to_owned(),
                status: status.to_owned(),
                detail,
                at: now_iso(),
            });
            i.jobs.truncate(JOBS_KEPT);
        });
    }

    pub fn snapshot(&self) -> Status {
        self.with(|i| Status {
            agent_version: crate::agent::AGENT_VERSION.into(),
            state: i.state,
            problem: i.problem.clone(),
            api_url: i.api_url.clone(),
            last_contact: i.last_contact.clone(),
            printers: i.printers.clone(),
            jobs: i.jobs.iter().cloned().collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_latest_jobs_first() {
        let board = Board::new();
        for n in 0..60 {
            board.job(&format!("job-{n}"), "sent", None);
        }
        let snap = board.snapshot();
        assert_eq!(snap.jobs.len(), JOBS_KEPT);
        assert_eq!(snap.jobs[0].job_id, "job-59");
    }

    #[test]
    fn online_clears_the_problem() {
        let board = Board::new();
        board.trouble("down".into());
        assert_eq!(board.snapshot().state, AgentState::Trouble);
        board.online();
        let snap = board.snapshot();
        assert_eq!((snap.state, snap.problem), (AgentState::Online, None));
        assert!(snap.last_contact.is_some());
    }
}
