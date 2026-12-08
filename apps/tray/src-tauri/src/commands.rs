//! What the web UI can ask for. Each command is one request on the control
//! pipe; the service decides who may do what (changes need an administrator).

use docchain_ipc::{
    ConnectionTest, ErrorCode, IpcError, LogLine, PIPE_NAME, ProbeResult, Queue, Request, Response,
    Settings, SettingsView, Status,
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

/// Opens the settings window: here if this process is elevated, otherwise
/// in a new process started through UAC.
#[tauri::command]
pub fn open_settings(app: AppHandle) -> Answer<()> {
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
