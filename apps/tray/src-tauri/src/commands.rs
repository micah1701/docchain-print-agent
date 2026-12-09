//! What the web UI can ask for. Each command is one request on the control
//! pipe; the service decides who may do what (changes need an administrator).

use docchain_ipc::{
    ConnectionTest, ErrorCode, IpcError, LogLine, NetworkPrinter, PIPE_NAME, PrinterSettings,
    ProbeResult, Queue, Request, Response, Settings, SettingsView, Status, TestPrintResult,
};
use serde::Serialize;
use tauri::AppHandle;

/// An error the UI can act on: `code` is notRunning, notAdmin, invalid,
/// failed or cancelled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommandError {
    pub code: &'static str,
    pub message: String,
}

impl CommandError {
    fn failed(message: impl Into<String>) -> Self {
        Self {
            code: "failed",
            message: message.into(),
        }
    }
}

type Answer<T> = Result<T, CommandError>;

/// Turns the service's answer, or the pipe's failure, into the UI's terms.
pub fn answer(result: Result<Response, IpcError>) -> Answer<Response> {
    match result {
        Ok(Response::Error { code, message }) => Err(CommandError {
            code: match code {
                ErrorCode::NotAdmin => "notAdmin",
                ErrorCode::Invalid => "invalid",
                ErrorCode::Failed => "failed",
            },
            message,
        }),
        Ok(response) => Ok(response),
        Err(IpcError::NotRunning) => Err(CommandError {
            code: "notRunning",
            message: IpcError::NotRunning.to_string(),
        }),
        Err(e) => Err(CommandError::failed(e.to_string())),
    }
}

#[cfg(windows)]
async fn ask(request: Request) -> Answer<Response> {
    answer(docchain_ipc::request(PIPE_NAME, &request).await)
}

#[cfg(not(windows))]
async fn ask(_: Request) -> Answer<Response> {
    let _ = PIPE_NAME;
    Err(CommandError::failed("The control pipe is Windows only"))
}

fn unexpected(response: &Response) -> CommandError {
    CommandError::failed(format!(
        "The service answered something unexpected: {response:?}"
    ))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub version: &'static str,
    /// Whether this window may change settings (it runs as administrator).
    pub elevated: bool,
}

#[tauri::command]
pub fn app_info() -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION"),
        elevated: crate::elevated(),
    }
}

#[tauri::command]
pub async fn status() -> Answer<Status> {
    match ask(Request::Status).await? {
        Response::Status(status) => Ok(status),
        other => Err(unexpected(&other)),
    }
}

#[tauri::command]
pub async fn log(after: u64) -> Answer<Vec<LogLine>> {
    match ask(Request::Log { after }).await? {
        Response::Log { lines } => Ok(lines),
        other => Err(unexpected(&other)),
    }
}

#[tauri::command]
pub async fn settings() -> Answer<SettingsView> {
    match ask(Request::GetSettings).await? {
        Response::Settings(view) => Ok(view),
        other => Err(unexpected(&other)),
    }
}

#[tauri::command]
pub async fn queues() -> Answer<Vec<Queue>> {
    match ask(Request::ListQueues).await? {
        Response::Queues { queues } => Ok(queues),
        other => Err(unexpected(&other)),
    }
}

/// `key`, when given, replaces the saved key; the key is never read back.
#[tauri::command]
pub async fn save_settings(settings: Settings, key: Option<String>) -> Answer<()> {
    let key = key.map(|k| k.trim().to_owned()).filter(|k| !k.is_empty());
    match ask(Request::SaveSettings { settings, key }).await? {
        Response::Saved => Ok(()),
        other => Err(unexpected(&other)),
    }
}

#[tauri::command]
pub async fn test_connection(api_url: String, key: Option<String>) -> Answer<ConnectionTest> {
    let key = key.map(|k| k.trim().to_owned()).filter(|k| !k.is_empty());
    match ask(Request::TestConnection { api_url, key }).await? {
        Response::Connection(test) => Ok(test),
        other => Err(unexpected(&other)),
    }
}

#[tauri::command]
pub async fn probe(printer: String, insecure: bool) -> Answer<ProbeResult> {
    match ask(Request::Probe { printer, insecure }).await? {
        Response::Probe(result) => Ok(result),
        other => Err(unexpected(&other)),
    }
}

#[tauri::command]
pub async fn discover_printers() -> Answer<Vec<NetworkPrinter>> {
    match ask(Request::DiscoverPrinters).await? {
        Response::Discovered { printers } => Ok(printers),
        other => Err(unexpected(&other)),
    }
}

#[tauri::command]
pub async fn test_print(printer: PrinterSettings) -> Answer<TestPrintResult> {
    match ask(Request::TestPrint { printer }).await? {
        Response::TestPrint(result) => Ok(result),
        other => Err(unexpected(&other)),
    }
}

/// The `Run` value that starts the tray: the installer's, for every user
/// (`--sign-in`), or the user's own (`--hidden`) when there is no installer's.
#[cfg(windows)]
const SIGN_IN_ENTRY: &str = "Doc Chain print agent";
/// Where the user's choice is kept when the installer's entry starts the tray.
#[cfg(windows)]
const PREFS_KEY: &str = r"Software\DocChain\PrintAgent";
#[cfg(windows)]
const START_AT_SIGN_IN: &str = "StartAtSignIn";

/// Whether this user wants the tray when the installer's entry starts it:
/// yes, unless they turned it off.
pub fn wants_sign_in() -> bool {
    #[cfg(windows)]
    {
        docchain_winsys::user_number(PREFS_KEY, START_AT_SIGN_IN)
            .map(|n| n != Some(0))
            .unwrap_or(true)
    }
    #[cfg(not(windows))]
    true
}

/// Whether the tray starts when the signed-in user signs in. Not through the
/// service: it is the user's own setting, kept in their part of the registry.
#[tauri::command]
pub fn autostart() -> Answer<bool> {
    #[cfg(windows)]
    {
        let failed = |e: std::io::Error| CommandError::failed(e.to_string());
        if docchain_winsys::machine_runs_at_sign_in(SIGN_IN_ENTRY).map_err(failed)? {
            return Ok(wants_sign_in());
        }
        docchain_winsys::run_at_sign_in(SIGN_IN_ENTRY)
            .map(|entry| entry.is_some())
            .map_err(failed)
    }
    #[cfg(not(windows))]
    Ok(false)
}

#[tauri::command]
pub fn set_autostart(on: bool) -> Answer<()> {
    #[cfg(windows)]
    {
        let failed = |e: std::io::Error| {
            CommandError::failed(format!("Could not change what starts at sign-in: {e}"))
        };
        if docchain_winsys::machine_runs_at_sign_in(SIGN_IN_ENTRY).map_err(failed)? {
            // The installer's entry starts it; a user entry would start it twice.
            docchain_winsys::set_run_at_sign_in(SIGN_IN_ENTRY, None).map_err(failed)?;
            return docchain_winsys::set_user_number(PREFS_KEY, START_AT_SIGN_IN, on.into())
                .map_err(failed);
        }
        let command = if on {
            let exe = std::env::current_exe().map_err(|e| CommandError::failed(e.to_string()))?;
            Some(format!("\"{}\" {}", exe.display(), crate::HIDDEN_ARG))
        } else {
            None
        };
        docchain_winsys::set_run_at_sign_in(SIGN_IN_ENTRY, command.as_deref()).map_err(failed)
    }
    #[cfg(not(windows))]
    {
        let _ = on;
        Err(CommandError::failed(
            "Starting at sign-in is Windows only, for now",
        ))
    }
}

/// Opens the settings window: here if this process is elevated, otherwise
/// in a new process started through UAC. Async, so it runs off the main
/// thread: building a window from a synchronous command deadlocks on Windows.
#[tauri::command]
pub async fn open_settings(app: AppHandle) -> Answer<()> {
    crate::tray::open_settings(&app)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_service_errors_to_codes() {
        let refused = answer(Ok(Response::Error {
            code: ErrorCode::NotAdmin,
            message: "Only administrators".into(),
        }));
        assert_eq!(refused.unwrap_err().code, "notAdmin");
        assert_eq!(
            answer(Err(IpcError::NotRunning)).unwrap_err().code,
            "notRunning"
        );
        let broken = answer(Err(IpcError::Garbled("x".into()))).unwrap_err();
        assert_eq!(broken.code, "failed");
        assert!(matches!(answer(Ok(Response::Saved)), Ok(Response::Saved)));
    }
}
