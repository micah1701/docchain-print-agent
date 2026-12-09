//! The service's end of the control pipe (see the `docchain-ipc` crate).
//! Anyone signed in may read status, log and settings, and look for
//! printers; changes, connection tests, probes and test pages need a caller
//! running as administrator.

use std::sync::Arc;
use std::time::Duration;

use docchain_ipc::{
    ConnectionTest, ErrorCode, PrinterSettings, ProbeResult, Queue, Request, Response,
    SettingsView, TestPrintResult, key_hint, read_message, write_message,
};
use docchain_protocol::JobMode;
use tokio::io::BufReader;
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::sync::watch;

use crate::agent::E2E_NOT_YET;
use crate::client::ApiClient;
use crate::config::PrinterConfig;
use crate::host::Host;
use crate::pdfium_dir;
use crate::printing::{Outcome, Printing};
use crate::testpage;

/// Who may change settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    /// Callers running as administrator (the service).
    Admins,
    /// Anyone who can open the pipe (tests only).
    Everyone,
}

pub const NOT_ADMIN: &str = "Changing the print agent needs an administrator: open the tray app's settings and approve the prompt, or run the command as administrator";

pub async fn serve(
    host: Arc<Host>,
    name: String,
    trust: Trust,
    mut stop: watch::Receiver<bool>,
) -> Result<(), String> {
    let open = |first| {
        docchain_winsys::create_pipe(&name, first)
            .map_err(|e| format!("Could not open the control pipe {name}: {e}"))
    };
    let mut server = open(true)?;
    tracing::debug!("Listening on {name}");
    loop {
        tokio::select! {
            connected = server.connect() => {
                if let Err(e) = connected {
                    tracing::warn!("A tray connection failed: {e}");
                    server = match open(false) {
                        Ok(next) => next,
                        Err(_) => {
                            drop(server);
                            reopen(&open).await?
                        }
                    };
                    continue;
                }
                match open(false) {
                    Ok(next) => {
                        let client = std::mem::replace(&mut server, next);
                        tokio::spawn(handle(host.clone(), client, trust));
                    }
                    // Only the service's account may add instances; elsewhere
                    // (a developer's `serve`) take one caller at a time.
                    Err(_) => {
                        handle(host.clone(), server, trust).await;
                        server = reopen(&open).await?;
                    }
                }
            }
            _ = stop.changed() => break,
        }
    }
    Ok(())
}

/// Opens the pipe again once the last instance has gone: tokio closes a
/// dropped pipe's handle only when its background read finishes.
async fn reopen(
    open: &impl Fn(bool) -> Result<NamedPipeServer, String>,
) -> Result<NamedPipeServer, String> {
    let mut last = None;
    for _ in 0..100 {
        match open(true) {
            Ok(server) => return Ok(server),
            Err(e) => last = Some(e),
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Err(last.unwrap_or_default())
}

async fn handle(host: Arc<Host>, pipe: NamedPipeServer, trust: Trust) {
    let mut pipe = BufReader::new(pipe);
    loop {
        let request = match read_message::<Request, _>(&mut pipe).await {
            Ok(Some(request)) => request,
            Ok(None) => return,
            Err(e) => {
                let _ =
                    write_message(pipe.get_mut(), &error(ErrorCode::Invalid, e.to_string())).await;
                return;
            }
        };
        let needs_admin = matches!(
            request,
            Request::SaveSettings { .. }
                | Request::TestConnection { .. }
                | Request::Probe { .. }
                | Request::TestPrint { .. }
        );
        let response = if needs_admin
            && trust == Trust::Admins
            && !docchain_winsys::client_is_admin(pipe.get_ref())
        {
            error(ErrorCode::NotAdmin, NOT_ADMIN.into())
        } else {
            answer(&host, request).await
        };
        if write_message(pipe.get_mut(), &response).await.is_err() {
            return;
        }
    }
}

fn error(code: ErrorCode, message: String) -> Response {
    Response::Error { code, message }
}

/// Answers one request (the caller's rights already checked).
pub async fn answer(host: &Host, request: Request) -> Response {
    match request {
        Request::Status => Response::Status(host.board.snapshot()),
        Request::Log { after } => Response::Log {
            lines: host.log.after(after),
        },
        Request::GetSettings => match (host.store.settings(), host.store.key()) {
            (Ok(settings), Ok(key)) => Response::Settings(SettingsView {
                settings,
                key_set: key.is_some(),
                key_hint: key.as_deref().and_then(key_hint),
            }),
            (Err(e), _) | (_, Err(e)) => error(ErrorCode::Failed, e),
        },
        Request::ListQueues => {
            match tokio::task::spawn_blocking(docchain_spooler::printers).await {
                Ok(Ok(queues)) => Response::Queues {
                    queues: queues
                        .into_iter()
                        .map(|q| Queue {
                            usable: !q
                                .port
                                .as_deref()
                                .is_some_and(docchain_spooler::prints_to_file),
                            state: format!("{:?}", q.state).to_lowercase(),
                            name: q.name,
                            driver: q.driver,
                            port: q.port,
                        })
                        .collect(),
                },
                Ok(Err(e)) => error(ErrorCode::Failed, e.to_string()),
                Err(e) => error(ErrorCode::Failed, e.to_string()),
            }
        }
        Request::DiscoverPrinters => {
            match crate::discovery::discover(Duration::from_secs(3)).await {
                Ok(printers) => Response::Discovered { printers },
                Err(e) => error(ErrorCode::Failed, e),
            }
        }
        Request::TestPrint { printer } => Response::TestPrint(test_print(host, printer).await),
        Request::SaveSettings { settings, key } => {
            match host.store.save(&settings, key.as_deref()) {
                Ok(()) => {
                    tracing::info!(
                        "Settings saved{}",
                        if key.is_some() {
                            ", with a new key"
                        } else {
                            ""
                        }
                    );
                    host.settings_changed();
                    Response::Saved
                }
                Err(e) => error(ErrorCode::Invalid, e),
            }
        }
        Request::TestConnection { api_url, key } => {
            Response::Connection(test_connection(host, &api_url, key).await)
        }
        Request::Probe { printer, insecure } => {
            let probed = match Printing::new("Doc Chain", pdfium_dir(host.pdfium_dir.clone())) {
                Ok(printing) => printing.probe(&printer, insecure, false).await,
                Err(e) => Err(e),
            };
            Response::Probe(match probed {
                Ok(lines) => ProbeResult { ok: true, lines },
                Err(e) => ProbeResult {
                    ok: false,
                    lines: vec![e],
                },
            })
        }
    }
}

/// Prints the test page, then follows the job in the background and logs
/// how it ended.
async fn test_print(host: &Host, printer: PrinterSettings) -> TestPrintResult {
    let failed = |message: String| TestPrintResult { ok: false, message };
    let user_name = match host.store.settings() {
        Ok(Some(settings)) => settings.user_name,
        _ => "Doc Chain".into(),
    };
    let printing = match Printing::new(&user_name, pdfium_dir(host.pdfium_dir.clone())) {
        Ok(printing) => Arc::new(printing),
        Err(e) => return failed(e),
    };
    let pdf = testpage::for_printer(&printer.name, &printer.connection, printer.color);
    let config = PrinterConfig {
        name: printer.name.clone(),
        connection: printer.connection.clone(),
        accept_invalid_certs: printer.accept_invalid_certs,
        color: printer.color,
    };
    tracing::info!("Printing a test page on {}", printer.name);
    let sent = match printing
        .print(&printer.connection, Some(&config), pdf, testpage::TITLE)
        .await
    {
        Ok(sent) => sent,
        Err(e) => {
            tracing::warn!("The test page for {} failed: {e}", printer.name);
            return failed(e);
        }
    };
    let message = format!(
        "Sent: printer job {}, {}. The log will say when it has printed",
        sent.job_id(),
        sent.how()
    );
    let name = printer.name;
    tokio::spawn(async move {
        for _ in 0..150 {
            tokio::time::sleep(Duration::from_secs(2)).await;
            match printing.check(&sent).await {
                Ok(Outcome::Printed) => {
                    tracing::info!("The test page printed on {name}");
                    return;
                }
                Ok(Outcome::Failed(e)) => {
                    tracing::warn!("The test page for {name} failed: {e}");
                    return;
                }
                Ok(Outcome::Pending) => {}
                Err(e) => tracing::debug!("Could not check the test page's job: {e}"),
            }
        }
        tracing::warn!("The test page for {name} had not printed after 5 minutes");
    });
    TestPrintResult { ok: true, message }
}

async fn test_connection(host: &Host, api_url: &str, key: Option<String>) -> ConnectionTest {
    let failed = |message: String| ConnectionTest {
        ok: false,
        message,
        mode: None,
    };
    let api_url = api_url.trim().trim_end_matches('/');
    if !(api_url.starts_with("https://") || api_url.starts_with("http://")) {
        return failed("The Doc Chain address starts with https://".into());
    }
    let key = match key.map(|k| k.trim().to_owned()).filter(|k| !k.is_empty()) {
        Some(key) => key,
        None => match host.store.key() {
            Ok(Some(key)) => key,
            Ok(None) => return failed("Give the agent's key (dck_...)".into()),
            Err(e) => return failed(e),
        },
    };
    if !key.starts_with("dck_") {
        return failed("The agent's key starts with dck_".into());
    }
    let api = match ApiClient::new(api_url, &key) {
        Ok(api) => api,
        Err(e) => return failed(e.to_string()),
    };
    match tokio::time::timeout(Duration::from_secs(20), api.keyring()).await {
        Err(_) => failed(format!("{api_url} did not answer within 20 seconds")),
        Ok(Err(e)) => failed(match e.status() {
            Some(401 | 403) => format!(
                "{e}. Check the key: it may have been revoked, or belong to something other than a print agent"
            ),
            Some(404) => format!("{e}. Check the address: it includes any prefix, such as /api"),
            _ => e.to_string(),
        }),
        Ok(Ok(keyring)) => match keyring.mode {
            JobMode::Managed => ConnectionTest {
                ok: true,
                message: "Connected to Doc Chain".into(),
                mode: Some("managed".into()),
            },
            JobMode::E2e => ConnectionTest {
                ok: false,
                message: E2E_NOT_YET.into(),
                mode: Some("e2e".into()),
            },
        },
    }
}
