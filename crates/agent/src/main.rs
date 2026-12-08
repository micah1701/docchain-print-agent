//! `docchain-print-agent`: run the agent, or check a printer.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use docchain_print_agent::agent::{AGENT_VERSION, Agent};
use docchain_print_agent::client::ApiClient;
use docchain_print_agent::config::{self, Env, PrinterConfig};
use docchain_print_agent::pdfium_dir;
use docchain_print_agent::printing::{Outcome, Printing};
use docchain_protocol::PrinterConnection;
use docchain_raster::Channels;
use docchain_render::{RasterFormat, RasterKind, Renderer};

#[derive(Parser)]
#[command(
    name = "docchain-print-agent",
    version,
    about = "The Doc Chain print agent"
)]
struct Cli {
    /// Directory holding pdfium.dll (default: beside the executable, else ./pdfium).
    #[arg(long, global = true, env = "DOCCHAIN_PDFIUM_DIR")]
    pdfium_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Wait for print jobs and print them, until stopped (Ctrl+C).
    Run {
        /// The configuration file.
        #[arg(long, short, env = "PRINT_AGENT_CONFIG", default_value = "agent.json")]
        config: PathBuf,
    },
    /// List the printers installed on this computer (for `queue` connections).
    Printers,
    /// Ask a printer about itself and say how the agent would print to it:
    /// an ipp:// or ipps:// address, or the name of a printer on this computer.
    Probe {
        printer: String,
        /// Accept a self-signed certificate (ipps://).
        #[arg(long)]
        insecure: bool,
        /// Choose color raster when the printer has it.
        #[arg(long)]
        color: bool,
    },
    /// Print a local PDF the way the agent prints jobs: to an ipp:// or
    /// ipps:// address, or to a printer on this computer by name.
    PrintFile {
        printer: String,
        pdf: PathBuf,
        #[arg(long)]
        insecure: bool,
        #[arg(long)]
        color: bool,
        /// For a printer on this computer: save to this file instead of
        /// printing (needed by "Microsoft Print to PDF").
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Render a PDF to a PWG raster or URF file, to inspect what a printer would get.
    Convert {
        pdf: PathBuf,
        out: PathBuf,
        #[arg(long, value_enum, default_value_t = Kind::Pwg)]
        kind: Kind,
        #[arg(long, default_value_t = 300)]
        dpi: u32,
        #[arg(long)]
        color: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Kind {
    Pwg,
    Urf,
}

fn is_ipp(printer: &str) -> bool {
    let lower = printer.to_ascii_lowercase();
    lower.starts_with("ipp://") || lower.starts_with("ipps://")
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_target(false)
        // No color codes in log files or the service's output.
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .init();
    let cli = Cli::parse();
    let runtime = tokio::runtime::Runtime::new().expect("a Tokio runtime");
    match runtime.block_on(run(cli)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<()> {
    let pdfium = pdfium_dir(cli.pdfium_dir.clone());
    match cli.command {
        Command::Run { config } => {
            let config = config::load(&config, &Env::from_process()).map_err(anyhow::Error::msg)?;
            std::fs::create_dir_all(&config.state_dir)
                .with_context(|| format!("Could not create {}", config.state_dir.display()))?;
            let printing = Printing::new(
                &config.user_name,
                pdfium_dir(config.pdfium_dir.clone().or(cli.pdfium_dir)),
            )
            .map_err(anyhow::Error::msg)?;
            let api = ApiClient::new(&config.api_url, &config.key)?;
            tracing::info!(
                "Doc Chain print agent {AGENT_VERSION}, reporting to {}",
                config.api_url
            );
            let agent = Agent::new(config, api, printing, Duration::from_secs(5));
            let (stop, stopped) = tokio::sync::watch::channel(false);
            tokio::spawn(async move {
                if tokio::signal::ctrl_c().await.is_ok() {
                    tracing::info!("Stopping after the current step");
                    let _ = stop.send(true);
                }
            });
            agent.run(stopped).await;
            tracing::info!("Stopped");
            Ok(())
        }
        Command::Printers => {
            let printers = docchain_spooler::printers()?;
            if printers.is_empty() {
                println!("No printers are installed on this computer");
            }
            for q in printers {
                println!("{}", q.name);
                println!("    driver: {}", q.driver.as_deref().unwrap_or("(unknown)"));
                println!("    port:   {}", q.port.as_deref().unwrap_or("(unknown)"));
                println!("    state:  {:?}", q.state);
            }
            println!();
            println!("Use a name in agent.json as {{\"kind\": \"queue\", \"name\": \"...\"}}");
            Ok(())
        }
        Command::Probe {
            printer,
            insecure,
            color,
        } => {
            if !is_ipp(&printer) {
                let q = docchain_spooler::printer(&printer)?;
                println!("Printer:  {} (on this computer)", q.name);
                println!("Driver:   {}", q.driver.as_deref().unwrap_or("(unknown)"));
                println!("Port:     {}", q.port.as_deref().unwrap_or("(unknown)"));
                println!("State:    {:?}", q.state);
                if q.port
                    .as_deref()
                    .is_some_and(docchain_spooler::prints_to_file)
                {
                    println!(
                        "It saves to a file instead of printing, so the agent cannot use it for jobs"
                    );
                } else {
                    println!(
                        "The agent would draw each page with this printer's driver ({})",
                        if color { "color" } else { "grayscale" }
                    );
                }
                return Ok(());
            }
            let uri = printer;
            let printing = Printing::new("Doc Chain", pdfium).map_err(anyhow::Error::msg)?;
            let caps = printing
                .capabilities(&uri, insecure)
                .await
                .map_err(anyhow::Error::msg)?;
            println!(
                "Printer:  {}",
                caps.make_model.as_deref().unwrap_or("(no make and model)")
            );
            println!(
                "State:    {}",
                match caps.state {
                    Some(3) => "idle",
                    Some(4) => "processing",
                    Some(5) => "stopped",
                    _ => "unknown",
                }
            );
            if let Some(message) = &caps.state_message {
                println!("Message:  {message}");
            }
            println!("Formats:  {}", caps.formats.join(", "));
            match caps.choose(color) {
                Ok(format) => println!("The agent would send: {format}"),
                Err(e) => println!("{e}"),
            }
            Ok(())
        }
        Command::PrintFile {
            printer,
            pdf,
            insecure,
            color,
            output,
        } => {
            let bytes =
                std::fs::read(&pdf).with_context(|| format!("Could not read {}", pdf.display()))?;
            let printing = Printing::new("Doc Chain", pdfium).map_err(anyhow::Error::msg)?;
            let title = pdf.file_name().map_or("Doc Chain test".into(), |n| {
                n.to_string_lossy().into_owned()
            });
            let sent = if is_ipp(&printer) {
                let connection = PrinterConnection::Ipp { uri: printer };
                let settings = PrinterConfig {
                    name: "test".into(),
                    connection: connection.clone(),
                    accept_invalid_certs: insecure,
                    color,
                };
                printing
                    .print(&connection, Some(&settings), bytes, &title)
                    .await
            } else {
                printing.spool(&printer, bytes, &title, color, output).await
            }
            .map_err(anyhow::Error::msg)?;
            println!(
                "Printer job {}, {}; waiting for it to finish",
                sent.job_id(),
                sent.how()
            );
            for _ in 0..120 {
                match printing.check(&sent).await.map_err(anyhow::Error::msg)? {
                    Outcome::Printed => {
                        println!("Printed");
                        return Ok(());
                    }
                    Outcome::Failed(detail) => bail!(detail),
                    Outcome::Pending => tokio::time::sleep(Duration::from_secs(2)).await,
                }
            }
            bail!("Not finished after 4 minutes")
        }
        Command::Convert {
            pdf,
            out,
            kind,
            dpi,
            color,
        } => {
            let bytes =
                std::fs::read(&pdf).with_context(|| format!("Could not read {}", pdf.display()))?;
            let renderer = Renderer::load(&pdfium)?;
            let format = RasterFormat {
                kind: match kind {
                    Kind::Pwg => RasterKind::Pwg,
                    Kind::Urf => RasterKind::Urf,
                },
                dpi,
                channels: if color { Channels::Rgb } else { Channels::Gray },
            };
            let raster =
                tokio::task::spawn_blocking(move || renderer.to_raster(&bytes, format)).await??;
            std::fs::write(&out, &raster)
                .with_context(|| format!("Could not write {}", out.display()))?;
            println!("Wrote {} ({} bytes)", out.display(), raster.len());
            Ok(())
        }
    }
}
