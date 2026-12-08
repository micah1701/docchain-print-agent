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
        let printed = self
            .client(insecure)
            .print_job(&uri, format.mime_type(), title, document)
            .await
            .map_err(|e| e.to_string())?;
        Ok(Sent::Ipp {
            uri,
            insecure,
            job_id: printed.job_id,
            format,
        })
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
