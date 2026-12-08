//! A small IPP client (RFC 8010 encoding, RFC 8011 operations): Print-Job,
//! Get-Job-Attributes to follow a job, Get-Jobs to find one by name, and
//! Get-Printer-Attributes to learn
//! which document formats a printer takes. IPP is binary over HTTP POST;
//! `ipp://` is `http://` on port 631 and `ipps://` is `https://`.
//!
//! Ported from Doc Chain's TypeScript agent (`apps/print-agent/src/ipp.ts`).

mod client;
mod formats;
mod message;

pub use client::{IppClient, JobSummary, PrintedJob, http_url};
pub use formats::{Capabilities, ColorMode, DocumentFormat, Raster, RasterKind};
pub use message::{Attribute, Group, Message, Value, decode, encode};

/// Operation codes (RFC 8011 5.4).
pub mod operation {
    pub const PRINT_JOB: u16 = 0x0002;
    pub const GET_JOB_ATTRIBUTES: u16 = 0x0009;
    pub const GET_JOBS: u16 = 0x000A;
    pub const GET_PRINTER_ATTRIBUTES: u16 = 0x000B;
}

/// Value and delimiter tags (RFC 8010 3.5).
pub mod tag {
    pub const OPERATION: u8 = 0x01;
    pub const JOB: u8 = 0x02;
    pub const END: u8 = 0x03;
    pub const PRINTER: u8 = 0x04;
    pub const UNSUPPORTED: u8 = 0x05;
    pub const INTEGER: u8 = 0x21;
    pub const BOOLEAN: u8 = 0x22;
    pub const ENUM: u8 = 0x23;
    pub const RESOLUTION: u8 = 0x32;
    pub const RANGE: u8 = 0x33;
    pub const TEXT: u8 = 0x41;
    pub const NAME: u8 = 0x42;
    pub const KEYWORD: u8 = 0x44;
    pub const URI: u8 = 0x45;
    pub const CHARSET: u8 = 0x47;
    pub const LANGUAGE: u8 = 0x48;
    pub const MIME_TYPE: u8 = 0x49;
}

/// Job states (RFC 8011 5.3.7).
pub mod job_state {
    pub const PENDING: i32 = 3;
    pub const HELD: i32 = 4;
    pub const PROCESSING: i32 = 5;
    pub const STOPPED: i32 = 6;
    pub const CANCELED: i32 = 7;
    pub const ABORTED: i32 = 8;
    pub const COMPLETED: i32 = 9;
}

/// Printer states (RFC 8011 5.4.11).
pub mod printer_state {
    pub const IDLE: i32 = 3;
    pub const PROCESSING: i32 = 4;
    pub const STOPPED: i32 = 5;
}

#[derive(Debug, thiserror::Error)]
pub enum IppError {
    #[error("The printer could not be reached: {0}")]
    Unreachable(String),
    #[error("The printer answered HTTP {0}")]
    Http(u16),
    #[error("{message}")]
    Refused { status: u16, message: String },
    #[error("The printer's answer is not valid IPP: {0}")]
    Malformed(String),
    #[error("{0}")]
    Other(String),
}

impl IppError {
    /// The IPP status code of a refusal.
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Refused { status, .. } => Some(*status),
            _ => None,
        }
    }
}

/// `client-error-document-format-not-supported`.
pub const STATUS_DOCUMENT_FORMAT_NOT_SUPPORTED: u16 = 0x040A;
