//! The agent as the service runs it: settings from the [`Store`], restarted
//! when they change, with its status on a [`Board`] that outlives each run.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use docchain_ipc::AgentState;
use tokio::sync::{Notify, watch};

use crate::agent::Agent;
use crate::client::ApiClient;
use crate::config::Config;
use crate::logbuf::LogBuffer;
use crate::pdfium_dir;
use crate::printing::Printing;
use crate::status::Board;
use crate::store::Store;

pub struct Host {
    pub store: Store,
    pub board: Arc<Board>,
    pub log: LogBuffer,
    /// Where pdfium.dll is; by default beside the executable.
    pub pdfium_dir: Option<PathBuf>,
    watch_every: Duration,
    changed: Notify,
}

impl Host {
    pub fn new(
        store: Store,
        log: LogBuffer,
        pdfium_dir: Option<PathBuf>,
        watch_every: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            board: Arc::new(Board::new()),
            log,
            pdfium_dir,
            watch_every,
            changed: Notify::new(),
        })
    }

    /// Restarts the agent with the saved settings.
    pub fn settings_changed(&self) {
        self.changed.notify_one();
    }

    fn start(&self, config: Config) -> Result<Arc<Agent>, String> {
        std::fs::create_dir_all(&config.state_dir)
            .map_err(|e| format!("Could not create {}: {e}", config.state_dir.display()))?;
        let printing = Printing::new(&config.user_name, pdfium_dir(self.pdfium_dir.clone()))?;
        let api = ApiClient::new(&config.api_url, &config.key)
            .map_err(|e| e.to_string())?
            .with_instance(crate::state::instance_id(&config.state_dir));
        tracing::info!("Reporting to {}", config.api_url);
        Ok(Agent::with_board(
            config,
            api,
            printing,
            self.watch_every,
            self.board.clone(),
        ))
    }

    /// Runs the agent until `stop` turns true, restarting it whenever the
    /// settings change, and waiting while there are none.
    pub async fn run(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        while !*stop.borrow() {
            let agent = match self.store.config(self.pdfium_dir.clone()) {
                Ok(Some(config)) => match self.start(config) {
                    Ok(agent) => Some(agent),
                    Err(e) => {
                        tracing::error!("{e}");
                        self.board.trouble(e);
                        None
                    }
                },
                Ok(None) => {
                    tracing::info!(
                        "Not set up yet: waiting for settings from the tray app or `setup`"
                    );
                    self.board.set(AgentState::NotSetUp, None);
                    None
                }
                Err(e) => {
                    tracing::error!("{e}");
                    self.board.trouble(e);
                    None
                }
            };
            let restart = match agent {
                Some(agent) => {
                    let (halt, halted) = watch::channel(false);
                    let task = tokio::spawn(agent.run(halted));
                    let restart = tokio::select! {
                        _ = stop.changed() => false,
                        () = self.changed.notified() => true,
                    };
                    let _ = halt.send(true);
                    let _ = task.await;
                    restart
                }
                None => tokio::select! {
                    _ = stop.changed() => false,
                    () = self.changed.notified() => true,
                },
            };
            if !restart {
                break;
            }
            tracing::info!("Settings changed: restarting the agent");
        }
        self.board.set(AgentState::Stopped, None);
    }
}

/// Runs the agent and the control pipe `pipe` until `stop` turns true.
#[cfg(windows)]
pub async fn serve(
    host: Arc<Host>,
    pipe: String,
    trust: crate::control::Trust,
    stop: watch::Receiver<bool>,
) -> Result<(), String> {
    host.store.prepare()?;
    let control = tokio::spawn(crate::control::serve(
        host.clone(),
        pipe,
        trust,
        stop.clone(),
    ));
    host.run(stop).await;
    control.await.map_err(|e| e.to_string())?
}
