//! The control pipe between the print agent's Windows service and the tray
//! app (or the `status` and `setup` commands).
//!
//! One JSON object per line: the client writes a [`Request`], the service
//! answers with a [`Response`], and the client may send more on the same
//! connection. The service answers anyone signed in to the computer for
//! status, log and settings; changes, connection tests and probes need a
//! caller running as administrator (past UAC). The API key is never sent
//! back: only whether one is set, and its public prefix.

use docchain_protocol::{AgentPrinter, PrinterConnection};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

/// The service's pipe.
pub const PIPE_NAME: &str = r"\\.\pipe\docchain-print-agent";

/// The longest line either side accepts.
pub const MAX_LINE: usize = 1024 * 1024;

/// The agent's settings, as kept in `agent.json` (the key is kept apart).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub api_url: String,
    #[serde(default)]
    pub printers: Vec<PrinterSettings>,
    #[serde(default)]
    pub discover_queues: bool,
    #[serde(default = "default_watch_minutes")]
    pub watch_minutes: u32,
    #[serde(default = "default_user_name")]
    pub user_name: String,
    /// Install signed updates when they come out (the default); off, an
    /// administrator installs them.
    #[serde(default = "default_auto_update")]
    pub auto_update: bool,
}

fn default_auto_update() -> bool {
    true
}

fn default_watch_minutes() -> u32 {
    30
}
fn default_user_name() -> String {
    "Doc Chain".into()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrinterSettings {
    pub name: String,
    pub connection: PrinterConnection,
    #[serde(default)]
    pub accept_invalid_certs: bool,
    #[serde(default)]
    pub color: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Request {
    /// How the agent is doing (anyone).
    Status,
    /// Log lines after sequence number `after` (anyone).
    Log { after: u64 },
    /// The settings, without the key (anyone).
    GetSettings,
    /// The printers installed on this computer (anyone).
    ListQueues,
    /// Look for IPP printers on the local network (anyone).
    DiscoverPrinters,
    /// Replace the settings; `key`, when given, replaces the key (administrators).
    #[serde(rename_all = "camelCase")]
    SaveSettings {
        settings: Settings,
        key: Option<String>,
    },
    /// Try a Doc Chain address with `key`, or the saved key (administrators:
    /// it sends the saved key to the address given).
    #[serde(rename_all = "camelCase")]
    TestConnection {
        api_url: String,
        key: Option<String>,
    },
    /// Ask a printer about itself: an ipp:// address or a Windows printer name (administrators).
    Probe {
        printer: String,
        /// Accept a self-signed certificate (ipps://).
        #[serde(default)]
        insecure: bool,
    },
    /// Print a test page on a printer, saved or not (administrators).
    TestPrint { printer: PrinterSettings },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Response {
    Status(Status),
    Log { lines: Vec<LogLine> },
    Settings(SettingsView),
    Queues { queues: Vec<Queue> },
    Discovered { printers: Vec<NetworkPrinter> },
    Saved,
    Connection(ConnectionTest),
    Probe(ProbeResult),
    TestPrint(TestPrintResult),
    Error { code: ErrorCode, message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorCode {
    /// The request needs a caller running as administrator.
    NotAdmin,
    /// The request was not valid (bad settings, unknown request).
    Invalid,
    /// It was valid but did not work.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub agent_version: String,
    pub state: AgentState,
    /// Why the agent is in trouble, when it is.
    pub problem: Option<String>,
    pub api_url: Option<String>,
    /// The last time Doc Chain answered (RFC 3339).
    pub last_contact: Option<String>,
    /// The printers as last reported to Doc Chain.
    pub printers: Vec<AgentPrinter>,
    /// The latest jobs, newest first.
    pub jobs: Vec<JobEvent>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentState {
    /// No settings yet: run the setup.
    NotSetUp,
    Starting,
    /// Talking to Doc Chain.
    Online,
    /// Retrying: see `problem`.
    Trouble,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobEvent {
    pub job_id: String,
    /// sent, printed or failed.
    pub status: String,
    pub detail: Option<String>,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogLine {
    pub seq: u64,
    pub at: String,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    /// None until the agent is set up.
    pub settings: Option<Settings>,
    pub key_set: bool,
    /// The key's public part (`dck_<id>`), to tell keys apart.
    pub key_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Queue {
    pub name: String,
    pub driver: Option<String>,
    pub port: Option<String>,
    /// idle, processing or stopped.
    pub state: String,
    /// False for printers that never reach paper (a file or an app).
    pub usable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionTest {
    pub ok: bool,
    pub message: String,
    /// managed or e2e, when Doc Chain answered.
    pub mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeResult {
    pub ok: bool,
    /// Human-readable lines, as the `probe` command prints them.
    pub lines: Vec<String>,
}

/// An IPP printer that answered on the local network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkPrinter {
    /// The name it gives itself, e.g. `HP ENVY Inspire 7900 series [12AB34]`.
    pub name: String,
    pub make_model: Option<String>,
    /// Where it says it is, when its owner said.
    pub location: Option<String>,
    /// Its host name on the network, e.g. `HP12AB34.local`.
    pub host: String,
    /// Its IPv4 address, when it gave one.
    pub address: Option<String>,
    /// The address to print to: ipps:// when the printer offers it, by IP
    /// address when it gave one (keep it fixed in the router).
    pub uri: String,
    /// The printer's certificate will not be one a computer trusts (printers
    /// make their own), so an ipps:// address needs `acceptInvalidCerts`.
    pub accept_invalid_certs: bool,
    /// Whether it prints in color, when it says.
    pub color: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestPrintResult {
    pub ok: bool,
    pub message: String,
}

/// The key's public prefix: `dck_<id>` of `dck_<id>_<secret>`.
pub fn key_hint(key: &str) -> Option<String> {
    let rest = key.strip_prefix("dck_")?;
    let id = rest.split('_').next().filter(|id| !id.is_empty())?;
    Some(format!("dck_{id}"))
}

#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    #[error("The print agent service is not running")]
    NotRunning,
    // Not `#[from]`: that would make the error its own source, and an error
    // chain would say it twice.
    #[error("The print agent service did not answer: {0}")]
    Io(std::io::Error),
    #[error("The print agent service sent something unexpected: {0}")]
    Garbled(String),
}

impl From<std::io::Error> for IpcError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// Reads one line of JSON, at most [`MAX_LINE`] bytes. `None` at end of stream.
pub async fn read_message<T, R>(reader: &mut BufReader<R>) -> Result<Option<T>, IpcError>
where
    T: for<'de> Deserialize<'de>,
    R: AsyncRead + Unpin,
{
    let mut line = Vec::new();
    loop {
        let buf = reader.fill_buf().await?;
        if buf.is_empty() {
            return if line.is_empty() {
                Ok(None)
            } else {
                Err(IpcError::Garbled("the line ended early".into()))
            };
        }
        let (part, done) = match buf.iter().position(|&b| b == b'\n') {
            Some(at) => (&buf[..at], Some(at + 1)),
            None => (buf, None),
        };
        line.extend_from_slice(part);
        let used = done.unwrap_or(buf.len());
        reader.consume(used);
        if line.len() > MAX_LINE {
            return Err(IpcError::Garbled("the line is too long".into()));
        }
        if done.is_some() {
            return serde_json::from_slice(&line)
                .map(Some)
                .map_err(|e| IpcError::Garbled(e.to_string()));
        }
    }
}

pub async fn write_message<T: Serialize, W: AsyncWrite + Unpin>(
    writer: &mut W,
    message: &T,
) -> Result<(), IpcError> {
    let mut line = serde_json::to_vec(message).map_err(|e| IpcError::Garbled(e.to_string()))?;
    line.push(b'\n');
    writer.write_all(&line).await?;
    writer.flush().await?;
    Ok(())
}

/// A connection to the service.
#[cfg(windows)]
pub struct Client {
    pipe: BufReader<tokio::net::windows::named_pipe::NamedPipeClient>,
}

#[cfg(windows)]
impl Client {
    /// Connects to the pipe `name` (normally [`PIPE_NAME`]), waiting up to
    /// two seconds while every instance is busy.
    pub async fn connect(name: &str) -> Result<Self, IpcError> {
        const ERROR_FILE_NOT_FOUND: i32 = 2;
        const ERROR_PIPE_BUSY: i32 = 231;
        for _ in 0..40 {
            match docchain_winsys::open_pipe(name) {
                Ok(pipe) => {
                    return Ok(Self {
                        pipe: BufReader::new(pipe),
                    });
                }
                Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) => {
                    return Err(IpcError::NotRunning);
                }
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
                Err(e) => return Err(e.into()),
            }
        }
        Err(IpcError::Io(std::io::Error::other(
            "every connection is busy",
        )))
    }

    pub async fn request(&mut self, request: &Request) -> Result<Response, IpcError> {
        write_message(self.pipe.get_mut(), request).await?;
        read_message(&mut self.pipe)
            .await?
            .ok_or_else(|| IpcError::Garbled("the service hung up".into()))
    }
}

/// Connects, sends one request and returns the answer.
#[cfg(windows)]
pub async fn request(name: &str, request: &Request) -> Result<Response, IpcError> {
    Client::connect(name).await?.request(request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_look_like_this() {
        let save = Request::SaveSettings {
            settings: Settings {
                api_url: "https://dc.example.com/api".into(),
                printers: vec![PrinterSettings {
                    name: "Shipping".into(),
                    connection: PrinterConnection::Queue {
                        name: "Brother".into(),
                    },
                    accept_invalid_certs: false,
                    color: false,
                }],
                discover_queues: true,
                watch_minutes: 30,
                user_name: "Doc Chain".into(),
                auto_update: false,
            },
            key: None,
        };
        let json = serde_json::to_value(&save).unwrap();
        assert_eq!(json["type"], "saveSettings");
        assert_eq!(json["settings"]["apiUrl"], "https://dc.example.com/api");
        assert_eq!(json["settings"]["autoUpdate"], false);
        assert_eq!(
            json["settings"]["printers"][0]["connection"]["kind"],
            "queue"
        );
        let back: Request = serde_json::from_value(json).unwrap();
        assert_eq!(back, save);

        let error = Response::Error {
            code: ErrorCode::NotAdmin,
            message: "x".into(),
        };
        assert_eq!(
            serde_json::to_value(&error).unwrap(),
            serde_json::json!({ "type": "error", "code": "notAdmin", "message": "x" })
        );
    }

    #[test]
    fn hints_at_the_key_without_the_secret() {
        assert_eq!(key_hint("dck_ab12_s3cr3t").as_deref(), Some("dck_ab12"));
        assert_eq!(key_hint("nope"), None);
    }

    #[tokio::test]
    async fn frames_lines_and_refuses_long_ones() {
        let (client, server) = tokio::io::duplex(64);
        let (mut writer, mut reader) = (client, BufReader::new(server));
        let send = tokio::spawn(async move {
            write_message(&mut writer, &Request::Log { after: 7 })
                .await
                .unwrap();
            write_message(&mut writer, &Request::Status).await.unwrap();
        });
        assert_eq!(
            read_message::<Request, _>(&mut reader).await.unwrap(),
            Some(Request::Log { after: 7 })
        );
        assert_eq!(
            read_message::<Request, _>(&mut reader).await.unwrap(),
            Some(Request::Status)
        );
        send.await.unwrap();
        assert_eq!(read_message::<Request, _>(&mut reader).await.unwrap(), None);

        let long = vec![b'x'; MAX_LINE + 10];
        let mut reader = BufReader::new(&long[..]);
        assert!(read_message::<Request, _>(&mut reader).await.is_err());
    }
}
