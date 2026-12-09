//! `docchain-print-agent`: the Windows service, its setup and status, the
//! agent in the foreground, and printer checks.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use docchain_print_agent::agent::{AGENT_VERSION, Agent};
use docchain_print_agent::client::ApiClient;
use docchain_print_agent::config::{self, Env, PrinterConfig};
use docchain_print_agent::logbuf::LogBuffer;
use docchain_print_agent::pdfium_dir;
use docchain_print_agent::printing::{Outcome, Printing, is_ipp};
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
    /// Install, remove, start or stop the Windows service (as administrator).
    #[cfg(windows)]
    Service {
        #[command(subcommand)]
        action: ServiceCommand,
    },
    /// Show what the service is doing.
    #[cfg(windows)]
    Status {
        #[arg(long, default_value = docchain_ipc::PIPE_NAME, hide = true)]
        pipe: String,
    },
    /// Show the service's recent log (the last 1000 lines it keeps in memory).
    #[cfg(windows)]
    Log {
        #[arg(long, default_value = docchain_ipc::PIPE_NAME, hide = true)]
        pipe: String,
    },
    /// Give the service its settings (as administrator). The key comes from
    /// DOCCHAIN_AGENT_KEY, the --from file, or a prompt.
    #[cfg(windows)]
    Setup {
        /// The Doc Chain API, e.g. https://docchain.example.com/api.
        #[arg(long)]
        api_url: Option<String>,
        /// Take the settings (printers and all) from an agent.json file.
        #[arg(long)]
        from: Option<PathBuf>,
        #[arg(long, default_value = docchain_ipc::PIPE_NAME, hide = true)]
        pipe: String,
    },
    /// Check for and install signed updates.
    #[cfg(windows)]
    Update {
        #[command(subcommand)]
        action: UpdateCommand,
    },
    /// Run the service's work in this console instead (development).
    #[cfg(windows)]
    Serve {
        /// The settings folder (default %ProgramData%\DocChain\PrintAgent).
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(long, default_value = docchain_ipc::PIPE_NAME)]
        pipe: String,
    },
    /// Wait for print jobs and print them, until stopped (Ctrl+C), with the
    /// settings in a file instead of the service's.
    Run {
        /// The configuration file.
        #[arg(long, short, env = "PRINT_AGENT_CONFIG", default_value = "agent.json")]
        config: PathBuf,
    },
    /// List the printers installed on this computer (for `queue` connections).
    Printers,
    /// Look for IPP printers on the local network.
    Discover {
        /// How long to listen, in seconds.
        #[arg(long, default_value_t = 3)]
        wait: u64,
    },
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
    /// Print the agent's test page, the way the tray app's Test print does.
    TestPage {
        /// An ipp:// or ipps:// address, or a printer on this computer by name.
        printer: String,
        #[arg(long)]
        insecure: bool,
        #[arg(long)]
        color: bool,
        /// For a printer on this computer: save to this file instead of printing.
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

#[cfg(windows)]
#[derive(Subcommand, Clone, Copy, PartialEq, Eq)]
enum ServiceCommand {
    /// Register the service (starting with Windows) and start it.
    Install,
    /// Stop and remove the service. Its settings folder stays.
    Uninstall,
    Start,
    Stop,
    /// Create the settings folder, readable only by the service and
    /// administrators. The installer runs this; `install` does it too.
    #[command(hide = true)]
    Prepare,
    /// What Windows runs; not for use by hand.
    #[command(hide = true)]
    Run,
}

#[cfg(windows)]
#[derive(Subcommand, Clone, Copy, PartialEq, Eq)]
enum UpdateCommand {
    /// Say whether a newer signed version is out (installs nothing).
    Check,
    /// Install a newer signed version now, if there is one (as administrator).
    Install,
    /// What the last check found.
    Status,
    /// What the scheduled task runs, as SYSTEM: installs a newer signed
    /// version if automatic updates are on.
    #[command(hide = true)]
    Run,
    /// Register the scheduled task (the installer does this).
    #[command(hide = true)]
    Register,
    /// Remove the scheduled task (the installer does this).
    #[command(hide = true)]
    Unregister,
}

#[derive(Clone, Copy, ValueEnum)]
enum Kind {
    Pwg,
    Urf,
}

/// Logging: to the console, or for the service to daily files in its
/// settings folder; always into `log` too, for the tray app.
fn init_logging(
    log: &LogBuffer,
    to_files: Option<(PathBuf, &str)>,
) -> Option<tracing_appender::non_blocking::WorkerGuard> {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    let (console, files, guard) = match to_files {
        None => (
            Some(
                tracing_subscriber::fmt::layer()
                    .with_target(false)
                    // No color codes when the output goes to a file.
                    .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout())),
            ),
            None,
            None,
        ),
        Some((dir, prefix)) => {
            let appender = tracing_appender::rolling::Builder::new()
                .rotation(tracing_appender::rolling::Rotation::DAILY)
                .filename_prefix(prefix)
                .filename_suffix("log")
                .max_log_files(14)
                .build(&dir);
            match appender {
                Ok(appender) => {
                    let (writer, guard) = tracing_appender::non_blocking(appender);
                    let layer = tracing_subscriber::fmt::layer()
                        .with_target(false)
                        .with_ansi(false)
                        .with_writer(writer);
                    (None, Some(layer), Some(guard))
                }
                Err(_) => (None, None, None),
            }
        }
    };
    tracing_subscriber::registry()
        .with(filter)
        .with(console)
        .with(files)
        .with(log.clone())
        .init();
    guard
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let log = LogBuffer::new(1000);
    #[cfg(windows)]
    if let Command::Service {
        action: ServiceCommand::Run,
    } = cli.command
    {
        let store = docchain_print_agent::store::Store::machine();
        let _ = store.prepare();
        let _guard = init_logging(&log, Some((store.logs_dir(), "agent")));
        return match docchain_print_agent::service::run(log) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                tracing::error!("{error:#}");
                ExitCode::FAILURE
            }
        };
    }
    // The scheduled updater (as SYSTEM, no console) logs to its own daily files.
    #[cfg(windows)]
    let to_files = matches!(
        cli.command,
        Command::Update {
            action: UpdateCommand::Run
        }
    )
    .then(|| {
        (
            docchain_print_agent::store::Store::machine().logs_dir(),
            "update",
        )
    });
    #[cfg(not(windows))]
    let to_files = None;
    let _guard = init_logging(&log, to_files);
    let runtime = tokio::runtime::Runtime::new().expect("a Tokio runtime");
    match runtime.block_on(run(cli, log)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

/// A watch that turns true on Ctrl+C.
fn stop_on_ctrl_c() -> tokio::sync::watch::Receiver<bool> {
    let (stop, stopped) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            tracing::info!("Stopping after the current step");
            let _ = stop.send(true);
        }
    });
    stopped
}

async fn run(cli: Cli, log: LogBuffer) -> Result<()> {
    let pdfium = pdfium_dir(cli.pdfium_dir.clone());
    match cli.command {
        #[cfg(windows)]
        Command::Service { action } => {
            use docchain_print_agent::service;
            match action {
                ServiceCommand::Install => {
                    service::install()?;
                    println!(
                        "Installed and started the {} service",
                        service::SERVICE_NAME
                    );
                    println!(
                        "Next: `docchain-print-agent setup --api-url <url>` (as administrator)"
                    );
                }
                ServiceCommand::Uninstall => {
                    service::uninstall()?;
                    println!(
                        "Removed the service; its settings stay in %ProgramData%\\DocChain\\PrintAgent"
                    );
                }
                ServiceCommand::Prepare => {
                    // During an upgrade the old service may still be letting
                    // go of its files: try for a few seconds before failing.
                    let store = docchain_print_agent::store::Store::machine();
                    let mut tries = 0;
                    while let Err(error) = store.prepare() {
                        tries += 1;
                        if tries == 10 {
                            anyhow::bail!(error);
                        }
                        eprintln!("{error}; trying again");
                        std::thread::sleep(std::time::Duration::from_secs(1));
                    }
                }
                ServiceCommand::Start => service::start()?,
                ServiceCommand::Stop => service::stop()?,
                ServiceCommand::Run => unreachable!("handled in main"),
            }
            Ok(())
        }
        #[cfg(windows)]
        Command::Status { pipe } => windows_cli::status(&pipe).await,
        #[cfg(windows)]
        Command::Log { pipe } => windows_cli::log(&pipe).await,
        #[cfg(windows)]
        Command::Setup {
            api_url,
            from,
            pipe,
        } => windows_cli::setup(&pipe, api_url, from).await,
        #[cfg(windows)]
        Command::Update { action } => update(action).await,
        #[cfg(windows)]
        Command::Serve { dir, pipe } => {
            use docchain_print_agent::control::Trust;
            use docchain_print_agent::host::{self, Host};
            use docchain_print_agent::store::Store;
            let store = dir.map_or_else(Store::machine, Store::at);
            tracing::info!("Settings in {}, control pipe {pipe}", store.dir().display());
            let host = Host::new(store, log, cli.pdfium_dir, Duration::from_secs(5));
            host::serve(host, pipe, Trust::Admins, stop_on_ctrl_c())
                .await
                .map_err(anyhow::Error::msg)
        }
        Command::Run { config } => {
            let config = config::load(&config, &Env::from_process()).map_err(anyhow::Error::msg)?;
            std::fs::create_dir_all(&config.state_dir)
                .with_context(|| format!("Could not create {}", config.state_dir.display()))?;
            let printing = Printing::new(
                &config.user_name,
                pdfium_dir(config.pdfium_dir.clone().or(cli.pdfium_dir)),
            )
            .map_err(anyhow::Error::msg)?;
            let api = ApiClient::new(&config.api_url, &config.key)?
                .with_instance(docchain_print_agent::state::instance_id(&config.state_dir));
            tracing::info!(
                "Doc Chain print agent {AGENT_VERSION}, reporting to {}",
                config.api_url
            );
            let agent = Agent::new(config, api, printing, Duration::from_secs(5));
            let _ = &log;
            agent.run(stop_on_ctrl_c()).await;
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
        Command::Discover { wait } => {
            let found = docchain_print_agent::discovery::discover(Duration::from_secs(wait))
                .await
                .map_err(anyhow::Error::msg)?;
            if found.is_empty() {
                println!("No IPP printers answered on the network");
            }
            for p in found {
                println!("{}", p.name);
                if let Some(model) = &p.make_model {
                    println!("    model:    {model}");
                }
                if let Some(location) = &p.location {
                    println!("    location: {location}");
                }
                println!(
                    "    host:     {}{}",
                    p.host,
                    p.address.map(|a| format!(" ({a})")).unwrap_or_default()
                );
                println!(
                    "    address:  {}{}",
                    p.uri,
                    if p.accept_invalid_certs {
                        " (use --insecure: printers sign their own certificates)"
                    } else {
                        ""
                    }
                );
            }
            Ok(())
        }
        Command::Probe {
            printer,
            insecure,
            color,
        } => {
            let printing = Printing::new("Doc Chain", pdfium).map_err(anyhow::Error::msg)?;
            for line in printing
                .probe(&printer, insecure, color)
                .await
                .map_err(anyhow::Error::msg)?
            {
                println!("{line}");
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
            print_and_wait(&printing, printer, bytes, &title, insecure, color, output).await
        }
        Command::TestPage {
            printer,
            insecure,
            color,
            output,
        } => {
            let connection = if is_ipp(&printer) {
                PrinterConnection::Ipp {
                    uri: printer.clone(),
                }
            } else {
                PrinterConnection::Queue {
                    name: printer.clone(),
                }
            };
            let bytes = docchain_print_agent::testpage::for_printer(&printer, &connection, color);
            let printing = Printing::new("Doc Chain", pdfium).map_err(anyhow::Error::msg)?;
            let title = docchain_print_agent::testpage::TITLE;
            print_and_wait(&printing, printer, bytes, title, insecure, color, output).await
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

/// Prints `bytes` (a PDF) and waits for the job to finish.
async fn print_and_wait(
    printing: &Printing,
    printer: String,
    bytes: Vec<u8>,
    title: &str,
    insecure: bool,
    color: bool,
    output: Option<PathBuf>,
) -> Result<()> {
    let sent = if is_ipp(&printer) {
        let connection = PrinterConnection::Ipp { uri: printer };
        let settings = PrinterConfig {
            name: "test".into(),
            connection: connection.clone(),
            accept_invalid_certs: insecure,
            color,
        };
        printing
            .print(&connection, Some(&settings), bytes, title)
            .await
    } else {
        printing.spool(&printer, bytes, title, color, output).await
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

/// The commands that talk to the service over its pipe.
#[cfg(windows)]
mod windows_cli {
    use std::path::PathBuf;

    use anyhow::{Context, Result, bail};
    use docchain_ipc::{AgentState, Client, Request, Response, Settings};

    fn refused(response: Response) -> anyhow::Error {
        match response {
            Response::Error { message, .. } => anyhow::Error::msg(message),
            other => anyhow::anyhow!("Unexpected answer from the service: {other:?}"),
        }
    }

    pub async fn status(pipe: &str) -> Result<()> {
        let status = match docchain_ipc::request(pipe, &Request::Status).await? {
            Response::Status(status) => status,
            other => return Err(refused(other)),
        };
        println!("Doc Chain print agent {}", status.agent_version);
        let state = match status.state {
            AgentState::NotSetUp => "not set up (run `setup` as administrator)",
            AgentState::Starting => "starting",
            AgentState::Online => "online",
            AgentState::Trouble => "trouble",
            AgentState::Stopped => "stopped",
        };
        println!("State:         {state}");
        if let Some(problem) = &status.problem {
            println!("Problem:       {problem}");
        }
        if let Some(url) = &status.api_url {
            println!("Doc Chain:     {url}");
        }
        if let Some(at) = &status.last_contact {
            println!("Last contact:  {at}");
        }
        if !status.printers.is_empty() {
            println!("Printers:");
            for p in &status.printers {
                println!("  {} ({:?})", p.name, p.state);
            }
        }
        if !status.jobs.is_empty() {
            println!("Latest jobs:");
            for j in status.jobs.iter().take(10) {
                println!(
                    "  {}  {}  {}{}",
                    j.at,
                    j.status,
                    j.job_id,
                    j.detail
                        .as_deref()
                        .map(|d| format!(": {d}"))
                        .unwrap_or_default()
                );
            }
        }
        Ok(())
    }

    pub async fn log(pipe: &str) -> Result<()> {
        let mut client = Client::connect(pipe).await?;
        let mut after = 0;
        loop {
            let lines = match client.request(&Request::Log { after }).await? {
                Response::Log { lines } => lines,
                other => return Err(refused(other)),
            };
            let Some(last) = lines.last() else {
                return Ok(());
            };
            after = last.seq;
            for line in &lines {
                println!(
                    "{}  {:5}  {}",
                    line.at,
                    line.level.to_uppercase(),
                    line.message
                );
            }
        }
    }

    pub async fn setup(pipe: &str, api_url: Option<String>, from: Option<PathBuf>) -> Result<()> {
        if api_url.is_none() && from.is_none() {
            bail!("Give --api-url, --from agent.json, or both");
        }
        let mut client = Client::connect(pipe).await?;
        let current = match client.request(&Request::GetSettings).await? {
            Response::Settings(view) => view,
            other => return Err(refused(other)),
        };
        let mut file_key = None;
        let mut settings = match &from {
            Some(path) => {
                let text = std::fs::read_to_string(path)
                    .with_context(|| format!("Could not read {}", path.display()))?;
                let json: serde_json::Value = serde_json::from_str(&text)
                    .with_context(|| format!("{} is not valid JSON", path.display()))?;
                file_key = json.get("key").and_then(|k| k.as_str()).map(str::to_owned);
                serde_json::from_value::<Settings>(json)
                    .with_context(|| format!("{} is not a valid agent.json", path.display()))?
            }
            None => current.settings.clone().unwrap_or(Settings {
                api_url: String::new(),
                printers: Vec::new(),
                discover_queues: false,
                watch_minutes: 30,
                user_name: "Doc Chain".into(),
                auto_update: true,
            }),
        };
        if let Some(url) = api_url {
            settings.api_url = url;
        }
        let key = std::env::var("DOCCHAIN_AGENT_KEY")
            .ok()
            .filter(|k| !k.trim().is_empty())
            .or(file_key);
        let key = match key {
            Some(key) => Some(key),
            None if current.key_set => None,
            None => {
                eprint!("Paste the agent's key (dck_...): ");
                let mut line = String::new();
                std::io::stdin().read_line(&mut line)?;
                Some(line.trim().to_owned())
            }
        };
        if let Some(key) = &key {
            match client
                .request(&Request::TestConnection {
                    api_url: settings.api_url.clone(),
                    key: Some(key.clone()),
                })
                .await?
            {
                Response::Connection(test) if test.ok => println!("{}", test.message),
                Response::Connection(test) => bail!(test.message),
                other => return Err(refused(other)),
            }
        }
        match client
            .request(&Request::SaveSettings { settings, key })
            .await?
        {
            Response::Saved => {
                println!("Saved: the agent restarts with the new settings");
                Ok(())
            }
            other => Err(refused(other)),
        }
    }
}

#[cfg(windows)]
async fn update(action: UpdateCommand) -> Result<()> {
    use docchain_print_agent::store::Store;
    use docchain_print_agent::update::{self, Outcome};
    let store = Store::machine();
    match action {
        UpdateCommand::Status => {
            match update::read_status(&store) {
                Some(status) => println!("{}", serde_json::to_string_pretty(&status)?),
                None => println!("No update check has run yet"),
            }
            return Ok(());
        }
        UpdateCommand::Register => {
            let exe = std::env::current_exe()?;
            store.prepare().map_err(anyhow::Error::msg)?;
            return update::register_task(&exe, &store.state_dir()).map_err(anyhow::Error::msg);
        }
        UpdateCommand::Unregister => return update::unregister_task().map_err(anyhow::Error::msg),
        UpdateCommand::Check | UpdateCommand::Install | UpdateCommand::Run => {}
    }
    if action == UpdateCommand::Install && !docchain_winsys::is_elevated() {
        anyhow::bail!(
            "Installing an update needs an administrator: run this in a terminal opened as administrator"
        );
    }
    let install = action != UpdateCommand::Check;
    let outcome = update::run(&store, install, action == UpdateCommand::Install).await;
    match outcome.map_err(anyhow::Error::msg)? {
        Outcome::NoKey => {
            tracing::info!("This build has no update key, so it does not update itself")
        }
        Outcome::NotSetUp => {
            tracing::info!("Not set up yet, so there is no Doc Chain to ask for updates")
        }
        Outcome::UpToDate => tracing::info!("Up to date ({AGENT_VERSION})"),
        Outcome::Available(version) => tracing::info!(
            "Version {version} is out (this is {AGENT_VERSION}). {}",
            if install {
                "Automatic updates are off: an administrator can run `docchain-print-agent update install`"
            } else {
                "Run `docchain-print-agent update install` as administrator to install it"
            }
        ),
        Outcome::Installing(version) => tracing::info!(
            "Installing version {version}: the service restarts when it is done (log: update-{version}.log)"
        ),
    }
    Ok(())
}
