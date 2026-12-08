//! The Doc Chain agent routes. Every answer is checked against the protocol.

use std::time::Duration;

use docchain_protocol::{
    AgentKeyring, AgentProblem, INSTANCE_HEADER, JOB_CLAIMED, JobContent, JobList, PROTOCOL_HEADER,
    PROTOCOL_VERSION, ROUTE_PREFIX, ReportPrinters, StatusReport, Validate, routes,
};
use serde::de::DeserializeOwned;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// The server answered with an error status.
    #[error("{message}")]
    Problem {
        status: u16,
        message: String,
        code: Option<String>,
    },
    #[error("Doc Chain could not be reached: {0}")]
    Unreachable(String),
    #[error("Doc Chain sent an answer this agent does not understand: {0}")]
    Invalid(String),
}

impl ApiError {
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Problem { status, .. } => Some(*status),
            _ => None,
        }
    }

    /// Another running copy of this agent, with the same key, holds the job.
    pub fn is_claimed(&self) -> bool {
        matches!(self, Self::Problem { status: 409, code: Some(code), .. } if code == JOB_CLAIMED)
    }
}

pub struct ApiClient {
    http: reqwest::Client,
    base: String,
    key: String,
    instance: Option<String>,
}

impl ApiClient {
    pub fn new(api_url: &str, key: &str) -> Result<Self, ApiError> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .user_agent(concat!("docchain-print-agent/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| ApiError::Unreachable(e.to_string()))?;
        Ok(Self {
            http,
            base: format!("{}{ROUTE_PREFIX}", api_url.trim_end_matches('/')),
            key: key.to_owned(),
            instance: None,
        })
    }

    /// Names this running copy of the agent on every request (see [`crate::state::instance_id`]).
    pub fn with_instance(mut self, instance: String) -> Self {
        self.instance = Some(instance);
        self
    }

    fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        timeout: Duration,
    ) -> reqwest::RequestBuilder {
        let request = self
            .http
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(&self.key)
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .timeout(timeout);
        match &self.instance {
            Some(instance) => request.header(INSTANCE_HEADER, instance),
            None => request,
        }
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Result<reqwest::Response, ApiError> {
        let response = request
            .send()
            .await
            .map_err(|e| ApiError::Unreachable(error_chain(&e)))?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let problem = response.json::<AgentProblem>().await.ok();
        Err(ApiError::Problem {
            status: status.as_u16(),
            message: problem.as_ref().map_or_else(
                || format!("Doc Chain answered HTTP {}", status.as_u16()),
                |p| p.error.clone(),
            ),
            code: problem.and_then(|p| p.code),
        })
    }

    async fn json<T: DeserializeOwned + Validate>(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<T, ApiError> {
        let bytes = self
            .send(request)
            .await?
            .bytes()
            .await
            .map_err(|e| ApiError::Unreachable(error_chain(&e)))?;
        let value: T =
            serde_json::from_slice(&bytes).map_err(|e| ApiError::Invalid(e.to_string()))?;
        value.validate().map_err(ApiError::Invalid)?;
        Ok(value)
    }

    pub async fn report_printers(&self, report: &ReportPrinters) -> Result<(), ApiError> {
        self.send(
            self.request(
                reqwest::Method::PUT,
                routes::PRINTERS,
                Duration::from_secs(30),
            )
            .json(report),
        )
        .await
        .map(drop)
    }

    /// Jobs waiting for this agent; the server holds the request up to `wait_seconds` (0 to 25).
    pub async fn jobs(&self, wait_seconds: u32) -> Result<JobList, ApiError> {
        let path = format!("{}?wait={wait_seconds}", routes::JOBS);
        self.json(self.request(
            reqwest::Method::GET,
            &path,
            Duration::from_secs(u64::from(wait_seconds) + 20),
        ))
        .await
    }

    pub async fn content(&self, job_id: &str) -> Result<JobContent, ApiError> {
        self.json(self.request(
            reqwest::Method::GET,
            &routes::job(job_id),
            Duration::from_secs(30),
        ))
        .await
    }

    /// The bytes at a path the server named (a managed job's `pdfPath`).
    pub async fn bytes(&self, path: &str) -> Result<Vec<u8>, ApiError> {
        if !path.starts_with('/') || path.contains("://") {
            return Err(ApiError::Invalid(format!("unexpected path {path:?}")));
        }
        let response = self
            .send(self.request(reqwest::Method::GET, path, Duration::from_secs(300)))
            .await?;
        Ok(response
            .bytes()
            .await
            .map_err(|e| ApiError::Unreachable(error_chain(&e)))?
            .to_vec())
    }

    pub async fn keyring(&self) -> Result<AgentKeyring, ApiError> {
        self.json(self.request(
            reqwest::Method::GET,
            routes::KEYRING,
            Duration::from_secs(30),
        ))
        .await
    }

    pub async fn report(&self, job_id: &str, report: &StatusReport) -> Result<(), ApiError> {
        self.send(
            self.request(
                reqwest::Method::POST,
                &routes::job_status(job_id),
                Duration::from_secs(30),
            )
            .json(report),
        )
        .await
        .map(drop)
    }
}

/// An error with its causes (reqwest's top-level message says little alone).
pub fn error_chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(&format!(": {cause}"));
        source = cause.source();
    }
    text
}
