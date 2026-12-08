use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use crate::formats::{Capabilities, REQUESTED};
use crate::{Attribute, Group, IppError, Message, Value, decode, encode, operation, tag};

/// The HTTP address an `ipp://` or `ipps://` URI is reached at.
pub fn http_url(uri: &str) -> Result<String, IppError> {
    let (scheme, rest) = if let Some(rest) = uri.strip_prefix("ipps://") {
        ("https", rest)
    } else if let Some(rest) = uri.strip_prefix("ipp://") {
        ("http", rest)
    } else {
        return Err(IppError::Other(format!("Not an IPP address: {uri}")));
    };
    let (authority, path) = rest
        .find('/')
        .map_or((rest, "/"), |i| (&rest[..i], &rest[i..]));
    if authority.is_empty() {
        return Err(IppError::Other(format!("Not an IPP address: {uri}")));
    }
    // A port is given when the authority ends in :digits after any IPv6 brackets.
    let host_end = authority.rfind(']').map_or(0, |i| i + 1);
    let has_port = authority[host_end..].contains(':');
    let port = if has_port { "" } else { ":631" };
    Ok(format!("{scheme}://{authority}{port}{path}"))
}

/// A job the printer accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrintedJob {
    pub job_id: i32,
    pub state: Option<i32>,
}

/// A job in the printer's list (Get-Jobs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobSummary {
    pub job_id: i32,
    pub name: Option<String>,
    pub state: Option<i32>,
}

/// Talks IPP to printers. `user_name` is what printers show as the job's owner.
pub struct IppClient {
    http: reqwest::Client,
    user_name: String,
    next_request_id: AtomicU32,
}

impl IppClient {
    /// `accept_invalid_certs`: for `ipps://` printers with self-signed
    /// certificates (most of them). Never used for the Doc Chain API.
    pub fn new(user_name: &str, accept_invalid_certs: bool) -> Result<Self, IppError> {
        let http = reqwest::Client::builder()
            .danger_accept_invalid_certs(accept_invalid_certs)
            .connect_timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| IppError::Other(e.to_string()))?;
        Ok(Self {
            http,
            user_name: user_name.to_owned(),
            next_request_id: AtomicU32::new(1),
        })
    }

    fn request(
        &self,
        operation: u16,
        uri: &str,
        mut attributes: Vec<Attribute>,
        data: Vec<u8>,
    ) -> Message {
        let mut operation_attributes = vec![
            Attribute::text(tag::CHARSET, "attributes-charset", "utf-8"),
            Attribute::text(tag::LANGUAGE, "attributes-natural-language", "en"),
            Attribute::text(tag::URI, "printer-uri", uri),
            Attribute::text(tag::NAME, "requesting-user-name", &self.user_name),
        ];
        operation_attributes.append(&mut attributes);
        Message {
            code: operation,
            request_id: self.next_request_id.fetch_add(1, Ordering::Relaxed),
            groups: vec![Group {
                tag: tag::OPERATION,
                attributes: operation_attributes,
            }],
            data,
        }
    }

    async fn send(
        &self,
        uri: &str,
        message: Message,
        timeout: Duration,
    ) -> Result<Message, IppError> {
        let response = self
            .http
            .post(http_url(uri)?)
            .header("content-type", "application/ipp")
            .body(encode(&message))
            .timeout(timeout)
            .send()
            .await
            .map_err(|e| IppError::Unreachable(error_chain(&e)))?;
        if !response.status().is_success() {
            return Err(IppError::Http(response.status().as_u16()));
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|e| IppError::Unreachable(error_chain(&e)))?;
        let answer = decode(&bytes)?;
        if answer.code > 0x00FF {
            let detail = answer
                .text(tag::OPERATION, "status-message")
                .filter(|m| !m.is_empty());
            let mut message = format!(
                "The printer refused the job (IPP status 0x{:04x}",
                answer.code
            );
            if let Some(detail) = detail {
                message.push_str(&format!(": {detail}"));
            }
            message.push(')');
            return Err(IppError::Refused {
                status: answer.code,
                message,
            });
        }
        Ok(answer)
    }

    /// What the printer takes and how it is (Get-Printer-Attributes).
    pub async fn capabilities(&self, uri: &str) -> Result<Capabilities, IppError> {
        let requested = Attribute {
            tag: tag::KEYWORD,
            name: "requested-attributes".into(),
            values: REQUESTED
                .iter()
                .map(|name| Value::Text((*name).into()))
                .collect(),
        };
        let message = self.request(
            operation::GET_PRINTER_ATTRIBUTES,
            uri,
            vec![requested],
            vec![],
        );
        Ok(Capabilities::from_message(
            &self.send(uri, message, Duration::from_secs(30)).await?,
        ))
    }

    /// Sends a document with Print-Job.
    pub async fn print_job(
        &self,
        uri: &str,
        mime_type: &str,
        job_name: &str,
        document: Vec<u8>,
    ) -> Result<PrintedJob, IppError> {
        let attributes = vec![
            Attribute::text(tag::NAME, "job-name", job_name),
            Attribute::text(tag::MIME_TYPE, "document-format", mime_type),
        ];
        let message = self.request(operation::PRINT_JOB, uri, attributes, document);
        let answer = self.send(uri, message, Duration::from_secs(300)).await?;
        let job_id = answer.int(tag::JOB, "job-id").ok_or_else(|| {
            IppError::Other("The printer accepted the job but gave no job ID".into())
        })?;
        Ok(PrintedJob {
            job_id,
            state: answer.int(tag::JOB, "job-state"),
        })
    }

    /// The printer's jobs, newest first as most printers list them: those not
    /// yet finished, or (with `completed`) those finished. Read-only.
    pub async fn jobs(&self, uri: &str, completed: bool) -> Result<Vec<JobSummary>, IppError> {
        let requested = Attribute {
            tag: tag::KEYWORD,
            name: "requested-attributes".into(),
            values: ["job-id", "job-name", "job-state"]
                .iter()
                .map(|n| Value::Text((*n).into()))
                .collect(),
        };
        let which = if completed {
            "completed"
        } else {
            "not-completed"
        };
        let attributes = vec![
            Attribute::text(tag::KEYWORD, "which-jobs", which),
            requested,
        ];
        let message = self.request(operation::GET_JOBS, uri, attributes, vec![]);
        let answer = self.send(uri, message, Duration::from_secs(30)).await?;
        Ok(answer
            .groups
            .iter()
            .filter(|g| g.tag == tag::JOB)
            .filter_map(|g| {
                let find = |name: &str| g.attributes.iter().find(|a| a.name == name);
                Some(JobSummary {
                    job_id: find("job-id")?.values.first()?.as_int()?,
                    name: find("job-name")
                        .and_then(|a| a.values.first())
                        .and_then(|v| v.as_text())
                        .map(str::to_owned),
                    state: find("job-state")
                        .and_then(|a| a.values.first())
                        .and_then(|v| v.as_int()),
                })
            })
            .collect())
    }

    /// The state of a job the printer accepted (`job_state::*`).
    pub async fn job_state(&self, uri: &str, job_id: i32) -> Result<i32, IppError> {
        let attributes = vec![
            Attribute::new(tag::INTEGER, "job-id", Value::Integer(job_id)),
            Attribute::text(tag::KEYWORD, "requested-attributes", "job-state"),
        ];
        let message = self.request(operation::GET_JOB_ATTRIBUTES, uri, attributes, vec![]);
        let answer = self.send(uri, message, Duration::from_secs(30)).await?;
        answer
            .int(tag::JOB, "job-state")
            .ok_or_else(|| IppError::Other("The printer did not say how the job is going".into()))
    }
}

/// An error and its causes, which reqwest keeps apart ("error sending request" alone says little).
fn error_chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(&format!(": {cause}"));
        source = cause.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_ipp_uris_to_http() {
        assert_eq!(
            http_url("ipp://10.0.0.169").unwrap(),
            "http://10.0.0.169:631/"
        );
        assert_eq!(
            http_url("ipp://10.0.0.169/ipp/print").unwrap(),
            "http://10.0.0.169:631/ipp/print"
        );
        assert_eq!(
            http_url("ipps://printer.local:443/ipp/print").unwrap(),
            "https://printer.local:443/ipp/print"
        );
        assert_eq!(
            http_url("ipp://[fe80::1]/ipp").unwrap(),
            "http://[fe80::1]:631/ipp"
        );
        assert_eq!(
            http_url("ipp://[fe80::1]:8631/ipp").unwrap(),
            "http://[fe80::1]:8631/ipp"
        );
        assert!(http_url("http://printer").is_err());
        assert!(http_url("ipp:///x").is_err());
    }
}
