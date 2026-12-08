//! Getting a PDF onto paper, and following the job.
//!
//! - `ipp` connections: ask the printer what it takes, render raster pages
//!   when it does not take PDF, and send the job over IPP.
//! - `queue` connections: a printer installed in Windows, printed through
//!   the spooler (pdfium draws each page with the printer's own driver).

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use docchain_ipp::{
    Capabilities, ColorMode, DocumentFormat, IppClient, RasterKind, job_state, printer_state,
};
use docchain_protocol::{AgentPrinter, PrinterConnection, PrinterState};
use docchain_raster::Channels;
use docchain_render::{RasterFormat, Renderer};
use docchain_spooler::{JobState, QueueInfo, QueueState};

use crate::config::PrinterConfig;

/// A job the printer or the spooler accepted, to follow until it finishes.
#[derive(Debug, Clone)]
pub enum Sent {
    Ipp {
        uri: String,
        insecure: bool,
        job_id: i32,
        format: DocumentFormat,
    },
    Queue {
        name: String,
        job_id: u32,
    },
}

impl Sent {
    /// The printer's (or spooler's) job number, as reported to Doc Chain.
    pub fn job_id(&self) -> String {
        match self {
            Self::Ipp { job_id, .. } => job_id.to_string(),
            Self::Queue { job_id, .. } => job_id.to_string(),
        }
    }

    /// How the job went out, for the log.
    pub fn how(&self) -> String {
        match self {
            Self::Ipp { format, .. } => format!("sent as {format}"),
            Self::Queue { name, .. } => format!("spooled to the Windows printer {name:?}"),
        }
    }
}

/// What a canceled spooler job reports.
pub const DELETED_FROM_QUEUE: &str = "The job was deleted from the Windows print queue";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Printed,
    Pending,
    Failed(String),
}

pub struct Printing {
    ipp: IppClient,
    /// For printers configured with `acceptInvalidCerts`.
    ipp_insecure: IppClient,
    pdfium_dir: PathBuf,
}

/// pdfium binds once per process, so the renderer is shared by every
/// [`Printing`]; the first one to need it chooses the directory.
static RENDERER: OnceLock<Result<Arc<Renderer>, String>> = OnceLock::new();

impl Printing {
    pub fn new(user_name: &str, pdfium_dir: PathBuf) -> Result<Self, String> {
        Ok(Self {
            ipp: IppClient::new(user_name, false).map_err(|e| e.to_string())?,
            ipp_insecure: IppClient::new(user_name, true).map_err(|e| e.to_string())?,
            pdfium_dir,
        })
    }

    fn client(&self, insecure: bool) -> &IppClient {
        if insecure {
            &self.ipp_insecure
        } else {
            &self.ipp
        }
    }

    /// pdfium, loaded the first time a printer needs raster pages.
    fn renderer(&self) -> Result<Arc<Renderer>, String> {
        RENDERER
            .get_or_init(|| {
                Renderer::load(&self.pdfium_dir)
                    .map(Arc::new)
                    .map_err(|e| e.to_string())
            })
            .clone()
    }

    pub async fn capabilities(&self, uri: &str, insecure: bool) -> Result<Capabilities, String> {
        self.client(insecure)
            .capabilities(uri)
            .await
            .map_err(|e| e.to_string())
    }

    /// Sends `pdf` to the printer in the best format it takes.
    pub async fn print(
        &self,
        connection: &PrinterConnection,
        settings: Option<&PrinterConfig>,
        pdf: Vec<u8>,
        title: &str,
    ) -> Result<Sent, String> {
        let color = settings.is_some_and(|s| s.color);
        let uri = match connection {
            PrinterConnection::Ipp { uri } => uri.clone(),
            PrinterConnection::Queue { name } => {
                return self.spool(name, pdf, title, color, None).await;
            }
        };
        let insecure = settings.is_some_and(|s| s.accept_invalid_certs);
        let format = self.capabilities(&uri, insecure).await?.choose(color)?;
        let document = match format {
            DocumentFormat::Pdf => pdf,
            DocumentFormat::Raster(raster) => {
                let renderer = self.renderer()?;
                let format = RasterFormat {
                    kind: match raster.kind {
                        RasterKind::Pwg => docchain_render::RasterKind::Pwg,
                        RasterKind::Urf => docchain_render::RasterKind::Urf,
                    },
                    dpi: raster.dpi,
                    channels: match raster.color {
                        ColorMode::Gray => Channels::Gray,
                        ColorMode::Rgb => Channels::Rgb,
                    },
                };
                tokio::task::spawn_blocking(move || renderer.to_raster(&pdf, format))
                    .await
                    .map_err(|e| format!("Rendering stopped: {e}"))?
                    .map_err(|e| e.to_string())?
            }
        };
        tracing::info!("Sending {} bytes to {uri} as {format}", document.len());
        let job_id = match self
            .client(insecure)
            .print_job(&uri, format.mime_type(), title, document)
            .await
        {
            Ok(printed) => printed.job_id,
            // An error does not prove the printer lacks the job: the request
            // may have timed out after the printer took it, or another agent
            // with the same key sent it first (and this one got "busy").
            // Reporting such a job as failed invites a second print, so look
            // for it by its name (which carries the Doc Chain job ID) first.
            Err(error) => match self.find_job(&uri, insecure, title).await {
                Some(job_id) => {
                    tracing::warn!(
                        "The printer answered \"{error}\" but has the job (printer job {job_id}); following it"
                    );
                    job_id
                }
                None => return Err(error.to_string()),
            },
        };
        Ok(Sent::Ipp {
            uri,
            insecure,
            job_id,
            format,
        })
    }

    /// The printer's job named `title`, finished or not, if it lists one.
    async fn find_job(&self, uri: &str, insecure: bool, title: &str) -> Option<i32> {
        for completed in [false, true] {
            match self.client(insecure).jobs(uri, completed).await {
                Ok(jobs) => {
                    if let Some(job) = jobs.iter().find(|j| j.name.as_deref() == Some(title)) {
                        return Some(job.job_id);
                    }
                }
                Err(e) => tracing::debug!("Could not list the printer's jobs: {e}"),
            }
        }
        None
    }

    /// Prints `pdf` on the Windows printer `name`; `output` saves to that file
    /// instead (for printers such as "Microsoft Print to PDF").
    pub async fn spool(
        &self,
        name: &str,
        pdf: Vec<u8>,
        title: &str,
        color: bool,
        output: Option<PathBuf>,
    ) -> Result<Sent, String> {
        let renderer = self.renderer()?;
        let (name, title) = (name.to_owned(), title.to_owned());
        tracing::info!("Spooling {} bytes of PDF to {name:?}", pdf.len());
        tokio::task::spawn_blocking(move || {
            let options = docchain_spooler::PrintOptions {
                title: &title,
                color,
                output: output.as_deref(),
            };
            docchain_spooler::print_pdf(&renderer, &name, &pdf, &options)
                .map(|job_id| Sent::Queue { name, job_id })
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| format!("Printing stopped: {e}"))?
    }

    /// How a sent job is going.
    pub async fn check(&self, sent: &Sent) -> Result<Outcome, String> {
        let (uri, insecure, job_id) = match sent {
            Sent::Ipp {
                uri,
                insecure,
                job_id,
                ..
            } => (uri, *insecure, *job_id),
            Sent::Queue { name, job_id } => {
                let (name, job_id) = (name.clone(), *job_id);
                let state =
                    tokio::task::spawn_blocking(move || docchain_spooler::job(&name, job_id))
                        .await
                        .map_err(|e| e.to_string())?
                        .map_err(|e| e.to_string())?;
                return Ok(match state {
                    JobState::Printed | JobState::Gone => Outcome::Printed,
                    JobState::Canceled => Outcome::Failed(DELETED_FROM_QUEUE.into()),
                    JobState::Pending { problem } => {
                        if let Some(problem) = problem {
                            tracing::warn!("Spooler job {job_id} is waiting: {problem}");
                        }
                        Outcome::Pending
                    }
                });
            }
        };
        let state = self
            .client(insecure)
            .job_state(uri, job_id)
            .await
            .map_err(|e| e.to_string())?;
        Ok(match state {
            job_state::COMPLETED => Outcome::Printed,
            job_state::CANCELED => Outcome::Failed("The job was canceled at the printer".into()),
            job_state::ABORTED => Outcome::Failed("The printer stopped the job".into()),
            _ => Outcome::Pending,
        })
    }

    /// What `probe` says about a printer: an ipp:// or ipps:// address, or a
    /// Windows printer's name. Read-only.
    pub async fn probe(
        &self,
        printer: &str,
        insecure: bool,
        color: bool,
    ) -> Result<Vec<String>, String> {
        let mut lines = Vec::new();
        if !is_ipp(printer) {
            let name = printer.to_owned();
            let q = tokio::task::spawn_blocking(move || docchain_spooler::printer(&name))
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())?;
            lines.push(format!("Printer:  {} (on this computer)", q.name));
            lines.push(format!(
                "Driver:   {}",
                q.driver.as_deref().unwrap_or("(unknown)")
            ));
            lines.push(format!(
                "Port:     {}",
                q.port.as_deref().unwrap_or("(unknown)")
            ));
            lines.push(format!("State:    {:?}", q.state));
            if q.port
                .as_deref()
                .is_some_and(docchain_spooler::prints_to_file)
            {
                lines.push("It does not print on paper (a file or an app), so the agent cannot use it for jobs".into());
            } else {
                lines.push(format!(
                    "The agent would draw each page with this printer's driver ({})",
                    if color { "color" } else { "grayscale" }
                ));
            }
            return Ok(lines);
        }
        let caps = self.capabilities(printer, insecure).await?;
        lines.push(format!(
            "Printer:  {}",
            caps.make_model.as_deref().unwrap_or("(no make and model)")
        ));
        lines.push(format!(
            "State:    {}",
            match caps.state {
                Some(printer_state::IDLE) => "idle",
                Some(printer_state::PROCESSING) => "processing",
                Some(printer_state::STOPPED) => "stopped",
                _ => "unknown",
            }
        ));
        if let Some(message) = &caps.state_message {
            lines.push(format!("Message:  {message}"));
        }
        lines.push(format!("Formats:  {}", caps.formats.join(", ")));
        lines.push(match caps.choose(color) {
            Ok(format) => format!("The agent would send: {format}"),
            Err(e) => e,
        });
        Ok(lines)
    }

    /// A configured printer as the agent reports it: make, model and state from the printer itself.
    pub async fn describe(&self, printer: &PrinterConfig) -> AgentPrinter {
        let mut report = AgentPrinter {
            connection: printer.connection.clone(),
            name: printer.name.clone(),
            make_model: None,
            state: PrinterState::Unknown,
        };
        if let PrinterConnection::Queue { name } = &printer.connection {
            let name = name.clone();
            match tokio::task::spawn_blocking(move || docchain_spooler::printer(&name)).await {
                Ok(Ok(queue)) => {
                    report.make_model = queue.driver.map(|d| d.chars().take(200).collect());
                    report.state = queue_state(queue.state);
                }
                Ok(Err(e)) => tracing::warn!("{}: {e}", printer.name),
                Err(e) => tracing::warn!("{}: {e}", printer.name),
            }
        }
        if let PrinterConnection::Ipp { uri } = &printer.connection {
            let asked = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                self.capabilities(uri, printer.accept_invalid_certs),
            )
            .await;
            match asked {
                Ok(Ok(caps)) => {
                    report.make_model = caps.make_model.map(|m| m.chars().take(200).collect());
                    report.state = match (caps.accepting_jobs, caps.state) {
                        (Some(false), _) | (_, Some(printer_state::STOPPED)) => {
                            PrinterState::Stopped
                        }
                        (_, Some(printer_state::PROCESSING)) => PrinterState::Processing,
                        (_, Some(printer_state::IDLE)) => PrinterState::Idle,
                        _ => PrinterState::Unknown,
                    };
                }
                Ok(Err(e)) => tracing::warn!("{} ({uri}): {e}", printer.name),
                Err(_) => {
                    tracing::warn!("{} ({uri}) did not answer within 10 seconds", printer.name)
                }
            }
        }
        report
    }
}

/// Whether `printer` is an IPP address rather than a Windows printer name.
pub fn is_ipp(printer: &str) -> bool {
    let lower = printer.to_ascii_lowercase();
    lower.starts_with("ipp://") || lower.starts_with("ipps://")
}

fn queue_state(state: QueueState) -> PrinterState {
    match state {
        QueueState::Idle => PrinterState::Idle,
        QueueState::Processing => PrinterState::Processing,
        QueueState::Stopped => PrinterState::Stopped,
    }
}

/// The computer's own printers to report when `discoverQueues` is on, leaving
/// out those already configured and those that save to a file.
pub async fn discover_queues(configured: &[PrinterConfig]) -> Vec<AgentPrinter> {
    let found = match tokio::task::spawn_blocking(docchain_spooler::printers).await {
        Ok(Ok(found)) => found,
        Ok(Err(e)) => {
            tracing::warn!("Could not list this computer's printers: {e}");
            return Vec::new();
        }
        Err(e) => {
            tracing::warn!("Could not list this computer's printers: {e}");
            return Vec::new();
        }
    };
    found
        .into_iter()
        .filter(|q| {
            !q.port
                .as_deref()
                .is_some_and(docchain_spooler::prints_to_file)
        })
        .filter(|q| {
            !configured.iter().any(
                |p| matches!(&p.connection, PrinterConnection::Queue { name } if name == &q.name),
            )
        })
        .map(|q: QueueInfo| AgentPrinter {
            connection: PrinterConnection::Queue {
                name: q.name.clone(),
            },
            name: q.name.chars().take(200).collect(),
            make_model: q.driver.map(|d| d.chars().take(200).collect()),
            state: queue_state(q.state),
        })
        .collect()
}
