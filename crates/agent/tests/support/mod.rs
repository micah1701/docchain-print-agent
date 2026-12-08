//! Test doubles on local ports: an IPP printer and the Doc Chain agent routes.
// Shared by several test binaries, each using only part of it.
#![allow(dead_code, unused_imports)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use docchain_ipp::{Attribute, Group, Message, Value, decode, encode, job_state, operation, tag};
use serde_json::{Value as Json, json};

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("127.0.0.1:{}", address.port())
}

// ---------- the printer ----------

#[derive(Default)]
pub struct PrinterState {
    pub formats: Vec<&'static str>,
    /// Print-Job requests: (document-format, document).
    pub jobs: Vec<(String, Vec<u8>)>,
    /// Answer Print-Job with this IPP status instead of success.
    pub refuse_with: Option<u16>,
    /// Take the job, then answer with this IPP status anyway (as when a
    /// request times out after the printer has the job).
    pub print_then_answer: Option<u16>,
    /// The job-name of each printed job, for Get-Jobs.
    pub names: Vec<String>,
    pub job_state: i32,
}

#[derive(Clone)]
pub struct FakePrinter {
    pub uri: String,
    pub state: Arc<Mutex<PrinterState>>,
}

impl FakePrinter {
    pub async fn start(formats: &[&'static str]) -> Self {
        let state = Arc::new(Mutex::new(PrinterState {
            formats: formats.to_vec(),
            job_state: job_state::COMPLETED,
            ..Default::default()
        }));
        let router = Router::new()
            .route("/ipp/print", post(printer))
            .with_state(state.clone());
        let address = serve(router).await;
        Self {
            uri: format!("ipp://{address}/ipp/print"),
            state,
        }
    }

    pub fn jobs(&self) -> Vec<(String, Vec<u8>)> {
        self.state.lock().unwrap().jobs.clone()
    }
}

fn ok_group() -> Group {
    Group {
        tag: tag::OPERATION,
        attributes: vec![Attribute::text(tag::CHARSET, "attributes-charset", "utf-8")],
    }
}

async fn printer(State(state): State<Arc<Mutex<PrinterState>>>, body: Bytes) -> Response {
    let request = decode(&body).expect("valid IPP");
    let mut state = state.lock().unwrap();
    let mut reply = Message {
        code: 0,
        request_id: request.request_id,
        groups: vec![ok_group()],
        data: vec![],
    };
    match request.code {
        operation::GET_PRINTER_ATTRIBUTES => reply.groups.push(Group {
            tag: tag::PRINTER,
            attributes: vec![
                Attribute::text(tag::TEXT, "printer-make-and-model", "Fake LaserJet 9000"),
                Attribute::new(tag::ENUM, "printer-state", Value::Integer(3)),
                Attribute::new(
                    tag::BOOLEAN,
                    "printer-is-accepting-jobs",
                    Value::Boolean(true),
                ),
                Attribute {
                    tag: tag::MIME_TYPE,
                    name: "document-format-supported".into(),
                    values: state
                        .formats
                        .iter()
                        .map(|f| Value::Text((*f).into()))
                        .collect(),
                },
                Attribute::new(
                    tag::RESOLUTION,
                    "pwg-raster-document-resolution-supported",
                    Value::Resolution(300, 300, 3),
                ),
                Attribute::text(
                    tag::KEYWORD,
                    "pwg-raster-document-type-supported",
                    "sgray_8",
                ),
                Attribute {
                    tag: tag::KEYWORD,
                    name: "urf-supported".into(),
                    values: ["RS300", "W8"]
                        .iter()
                        .map(|v| Value::Text((*v).into()))
                        .collect(),
                },
            ],
        }),
        operation::PRINT_JOB => {
            if let Some(status) = state.refuse_with {
                reply.code = status;
                reply.groups[0].attributes.push(Attribute::text(
                    tag::TEXT,
                    "status-message",
                    "Document format not supported",
                ));
            } else {
                let format = request
                    .text(tag::OPERATION, "document-format")
                    .unwrap_or_default()
                    .to_owned();
                state.jobs.push((format, request.data.clone()));
                let name = request
                    .text(tag::OPERATION, "job-name")
                    .unwrap_or_default()
                    .to_owned();
                state.names.push(name);
                if let Some(status) = state.print_then_answer {
                    reply.code = status;
                    return ([("content-type", "application/ipp")], encode(&reply)).into_response();
                }
                reply.groups.push(Group {
                    tag: tag::JOB,
                    attributes: vec![
                        Attribute::new(
                            tag::INTEGER,
                            "job-id",
                            Value::Integer(100 + state.jobs.len() as i32),
                        ),
                        Attribute::new(tag::ENUM, "job-state", Value::Integer(job_state::PENDING)),
                    ],
                });
            }
        }
        operation::GET_JOB_ATTRIBUTES => reply.groups.push(Group {
            tag: tag::JOB,
            attributes: vec![Attribute::new(
                tag::ENUM,
                "job-state",
                Value::Integer(state.job_state),
            )],
        }),
        operation::GET_JOBS => {
            let completed = request.text(tag::OPERATION, "which-jobs") == Some("completed");
            if completed == (state.job_state == job_state::COMPLETED) {
                for (i, name) in state.names.iter().enumerate().rev() {
                    reply.groups.push(Group {
                        tag: tag::JOB,
                        attributes: vec![
                            Attribute::new(tag::INTEGER, "job-id", Value::Integer(101 + i as i32)),
                            Attribute::text(tag::NAME, "job-name", name),
                            Attribute::new(tag::ENUM, "job-state", Value::Integer(state.job_state)),
                        ],
                    });
                }
            }
        }
        other => panic!("unexpected IPP operation {other:#x}"),
    }
    ([("content-type", "application/ipp")], encode(&reply)).into_response()
}

// ---------- Doc Chain ----------

#[derive(Default)]
pub struct ApiState {
    pub key: String,
    pub mode: &'static str,
    /// Jobs `GET /jobs` lists until they get a status report.
    pub queued: Vec<Json>,
    /// Job ID to (content JSON, PDF bytes).
    pub content: HashMap<String, (Json, Vec<u8>)>,
    pub printer_reports: Vec<Json>,
    /// (job ID, status report).
    pub statuses: Vec<(String, Json)>,
    /// Jobs another copy of the agent holds: fetching them is refused with `job_claimed`.
    pub claimed: Vec<String>,
    /// The instance header of each content fetch.
    pub instances: Vec<Option<String>>,
}

#[derive(Clone)]
pub struct FakeApi {
    pub url: String,
    pub state: Arc<Mutex<ApiState>>,
}

pub const KEY: &str = "dck_testagent0001_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

impl FakeApi {
    pub async fn start() -> Self {
        let state = Arc::new(Mutex::new(ApiState {
            key: KEY.into(),
            mode: "managed",
            ..Default::default()
        }));
        let router = Router::new()
            .route("/api/v1/agent/printers", put(report_printers))
            .route("/api/v1/agent/jobs", get(jobs))
            .route("/api/v1/agent/jobs/{id}", get(content))
            .route("/api/v1/agent/jobs/{id}/pdf", get(pdf))
            .route("/api/v1/agent/jobs/{id}/status", post(status))
            .route("/api/v1/agent/keyring", get(keyring))
            .with_state(state.clone());
        let address = serve(router).await;
        Self {
            url: format!("http://{address}/api"),
            state,
        }
    }

    /// Queues a managed job for a printer (see [`job`]); `sha256` overrides the PDF's real hash.
    pub fn queue_managed(&self, job_id: &str, uri: &str, pdf: Vec<u8>, sha256: Option<&str>) {
        use sha2::Digest;
        let hash = sha256.map_or_else(|| hex::encode(sha2::Sha256::digest(&pdf)), str::to_owned);
        let mut state = self.state.lock().unwrap();
        state.queued.push(job(job_id, uri, "managed"));
        let content = json!({ "mode": "managed", "jobId": job_id, "pdfPath": format!("/jobs/{job_id}/pdf"), "sha256": hash });
        state.content.insert(job_id.into(), (content, pdf));
    }

    pub fn queue_e2e(&self, job_id: &str, uri: &str) {
        let mut state = self.state.lock().unwrap();
        state.queued.push(job(job_id, uri, "e2e"));
        let content = json!({
            "mode": "e2e", "jobId": job_id, "tenantId": "t1",
            "document": { "number": "SOP-1", "title": "T", "revision": 1, "renderId": "" },
            "source": { "kind": "revision", "fileId": "f1" },
            "copies": [{ "copyId": "c1", "number": 1, "of": 1, "pageCodes": ["p1"] }],
            "printedAt": "2026-12-08T14:30:00Z"
        });
        state.content.insert(job_id.into(), (content, vec![]));
    }

    pub fn statuses(&self, job_id: &str) -> Vec<Json> {
        let state = self.state.lock().unwrap();
        state
            .statuses
            .iter()
            .filter(|(id, _)| id == job_id)
            .map(|(_, s)| s.clone())
            .collect()
    }
}

/// A queued job for `target`: an ipp:// address, or else a Windows printer name.
pub fn job(job_id: &str, target: &str, mode: &str) -> Json {
    let connection = if target.starts_with("ipp://") || target.starts_with("ipps://") {
        json!({ "kind": "ipp", "uri": target })
    } else {
        json!({ "kind": "queue", "name": target })
    };
    json!({
        "jobId": job_id, "printerId": "printer-1",
        "connection": connection,
        "mode": mode, "copies": 1, "pageCount": 2, "queuedAt": "2026-12-08T14:30:00.000Z"
    })
}

type Api = State<Arc<Mutex<ApiState>>>;

fn check(state: &ApiState, headers: &HeaderMap) -> Result<(), Response> {
    let auth = headers.get("authorization").and_then(|v| v.to_str().ok());
    if auth != Some(&format!("Bearer {}", state.key)) {
        return Err((
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({ "error": "Bad key" })),
        )
            .into_response());
    }
    if headers
        .get("x-docchain-print-protocol")
        .and_then(|v| v.to_str().ok())
        != Some("1")
    {
        return Err((
            StatusCode::UPGRADE_REQUIRED,
            axum::Json(json!({ "error": "update", "code": "protocol_version" })),
        )
            .into_response());
    }
    Ok(())
}

async fn report_printers(
    State(state): Api,
    headers: HeaderMap,
    body: axum::Json<Json>,
) -> Response {
    let mut state = state.lock().unwrap();
    if let Err(r) = check(&state, &headers) {
        return r;
    }
    state.printer_reports.push(body.0);
    StatusCode::NO_CONTENT.into_response()
}

async fn jobs(State(state): Api, headers: HeaderMap) -> Response {
    let state = state.lock().unwrap();
    if let Err(r) = check(&state, &headers) {
        return r;
    }
    axum::Json(
        json!({ "jobs": state.queued, "retryAfter": if state.queued.is_empty() { 1 } else { 0 } }),
    )
    .into_response()
}

async fn content(State(state): Api, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let mut state = state.lock().unwrap();
    if let Err(r) = check(&state, &headers) {
        return r;
    }
    let instance = headers
        .get("x-docchain-agent-instance")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    state.instances.push(instance);
    if state.claimed.contains(&id) {
        return (
            StatusCode::CONFLICT,
            axum::Json(json!({ "error": "Another copy of this print agent is printing this job", "code": "job_claimed" })),
        )
            .into_response();
    }
    match state.content.get(&id) {
        Some((content, _)) => axum::Json(content.clone()).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            axum::Json(json!({ "error": "Not found" })),
        )
            .into_response(),
    }
}

async fn pdf(State(state): Api, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let state = state.lock().unwrap();
    if let Err(r) = check(&state, &headers) {
        return r;
    }
    match state.content.get(&id) {
        Some((_, pdf)) => ([("content-type", "application/pdf")], pdf.clone()).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn status(
    State(state): Api,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: axum::Json<Json>,
) -> Response {
    let mut state = state.lock().unwrap();
    if let Err(r) = check(&state, &headers) {
        return r;
    }
    let status = body.0["status"].as_str().unwrap_or_default().to_owned();
    state.statuses.push((id.clone(), body.0));
    state.queued.retain(|j| j["jobId"] != id.as_str());
    axum::Json(json!({ "jobId": id, "status": status })).into_response()
}

async fn keyring(State(state): Api, headers: HeaderMap) -> Response {
    let state = state.lock().unwrap();
    if let Err(r) = check(&state, &headers) {
        return r;
    }
    axum::Json(json!({ "mode": state.mode, "userId": "agent-user", "key": null })).into_response()
}

pub use docchain_render::testing::sample_pdf;
