//! Getting a PDF onto paper: ask the printer what it takes, render raster
//! pages when it does not take PDF, send the job, and follow it.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use docchain_ipp::{
    Capabilities, ColorMode, DocumentFormat, IppClient, RasterKind, job_state, printer_state,
};
use docchain_protocol::{AgentPrinter, PrinterConnection, PrinterState};
use docchain_raster::Channels;
use docchain_render::{RasterFormat, Renderer};

use crate::config::PrinterConfig;

/// Until the Windows spooler arrives (phase 2).
pub const QUEUE_NOT_YET: &str = "This version of the print agent prints only to ipp:// addresses; Windows printers come in a later version";

/// A job the printer accepted, to follow until it finishes.
#[derive(Debug, Clone)]
pub struct Sent {
    pub uri: String,
    pub insecure: bool,
    pub job_id: i32,
    pub format: DocumentFormat,
}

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
        let uri = match connection {
            PrinterConnection::Ipp { uri } => uri.clone(),
            PrinterConnection::Queue { .. } => return Err(QUEUE_NOT_YET.into()),
        };
        let insecure = settings.is_some_and(|s| s.accept_invalid_certs);
        let color = settings.is_some_and(|s| s.color);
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
        Ok(Sent {
            uri,
            insecure,
            job_id: printed.job_id,
            format,
        })
    }

    /// How a sent job is going.
    pub async fn check(&self, sent: &Sent) -> Result<Outcome, String> {
        let state = self
            .client(sent.insecure)
            .job_state(&sent.uri, sent.job_id)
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
