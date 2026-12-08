//! Printing through the Windows print spooler: list the installed printers,
//! print a PDF to one (each page rendered by pdfium and drawn with GDI, so
//! any printer with a Windows driver works), and follow the job.
//!
//! The Win32 calls, and the only `unsafe` code in the agent, are in the
//! `win` module. Elsewhere the functions return [`SpoolError::Unsupported`].

use std::path::Path;

use docchain_render::{RenderError, Renderer};

pub mod layout;
#[cfg(windows)]
mod win;

#[derive(Debug, thiserror::Error)]
pub enum SpoolError {
    #[error("There is no printer named {0:?} on this computer")]
    NotFound(String),
    #[error(
        "The printer {printer:?} does not print on paper (it saves to a file or sends to an app, port {port}), so the agent cannot use it"
    )]
    PrintsToFile { printer: String, port: String },
    #[error(transparent)]
    Render(#[from] RenderError),
    #[error("Windows could not {action}: {reason}")]
    Windows {
        action: &'static str,
        reason: String,
    },
    #[error("Printing to a computer's printers works only on Windows in this version")]
    Unsupported,
}

/// A printer installed on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueInfo {
    /// The name Windows shows, and the one a `queue` connection gives.
    pub name: String,
    pub driver: Option<String>,
    pub port: Option<String>,
    pub state: QueueState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueState {
    Idle,
    Processing,
    Stopped,
}

/// How a spooled job stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobState {
    /// Sent to the printer.
    Printed,
    /// Deleted before it printed.
    Canceled,
    /// Still in the queue; `problem` says why it is stuck, when it is.
    Pending { problem: Option<String> },
    /// No longer in the queue. The spooler removes a job once the printer has
    /// it (unless "keep printed documents" is on), so this means printed in
    /// all but the rare case of a job deleted between two checks.
    Gone,
}

#[derive(Debug, Clone, Default)]
pub struct PrintOptions<'a> {
    /// The document name in the print queue.
    pub title: &'a str,
    /// Ask the driver for color; otherwise monochrome.
    pub color: bool,
    /// Print to this file instead of the printer's port (for printers such as
    /// "Microsoft Print to PDF", and for tests).
    pub output: Option<&'a Path>,
}

/// The `JOB_STATUS_*` bits of `JOB_INFO_1`.
pub mod job_status {
    pub const PAUSED: u32 = 0x1;
    pub const ERROR: u32 = 0x2;
    pub const DELETING: u32 = 0x4;
    pub const OFFLINE: u32 = 0x20;
    pub const PAPEROUT: u32 = 0x40;
    pub const PRINTED: u32 = 0x80;
    pub const DELETED: u32 = 0x100;
    pub const BLOCKED_DEVQ: u32 = 0x200;
    pub const USER_INTERVENTION: u32 = 0x400;
    pub const COMPLETE: u32 = 0x1000;
}

/// A job's state from its status bits and the driver's status text.
pub fn job_state(status: u32, text: Option<&str>) -> JobState {
    use job_status::*;
    if status & (PRINTED | COMPLETE) != 0 {
        return JobState::Printed;
    }
    if status & (DELETING | DELETED) != 0 {
        return JobState::Canceled;
    }
    let text = text.map(str::trim).filter(|t| !t.is_empty());
    let problem = if status & PAPEROUT != 0 {
        Some("the printer is out of paper")
    } else if status & OFFLINE != 0 {
        Some("the printer is offline")
    } else if status & USER_INTERVENTION != 0 {
        Some("the printer needs attention")
    } else if status & BLOCKED_DEVQ != 0 {
        Some("the printer's driver could not print it")
    } else if status & ERROR != 0 {
        Some("the printer reported an error")
    } else if status & PAUSED != 0 {
        Some("the job is paused")
    } else {
        None
    };
    JobState::Pending {
        problem: match (problem, text) {
            (Some(p), Some(t)) => Some(format!("{p} ({t})")),
            (Some(p), None) => Some(p.to_owned()),
            (None, Some(t)) => Some(t.to_owned()),
            (None, None) => None,
        },
    }
}

/// The `PRINTER_STATUS_*` bits that mean the printer is not printing.
const STOPPED_STATUS: u32 = 0x1 // paused
    | 0x2 // error
    | 0x8 // paper jam
    | 0x10 // paper out
    | 0x80 // offline
    | 0x800 // output bin full
    | 0x1000 // not available
    | 0x40000 // toner out
    | 0x100000 // user intervention
    | 0x400000 // door open
    | 0x2000000; // server unknown
/// Busy, printing, processing, warming up, initializing.
const BUSY_STATUS: u32 = 0x200 | 0x400 | 0x4000 | 0x10000 | 0x8000;
/// `PRINTER_ATTRIBUTE_WORK_OFFLINE`: "use printer offline" is ticked.
const WORK_OFFLINE: u32 = 0x400;

/// What is wrong with a printer, from `PRINTER_INFO_2`'s `Status`, when its
/// jobs are stuck. Drivers often flag a stuck job only as "error" and put
/// the reason (out of paper, say) on the printer instead.
pub fn printer_problem(status: u32) -> Option<&'static str> {
    [
        (0x10, "the printer is out of paper"),
        (0x8, "the paper is jammed"),
        (0x400000, "the printer's door is open"),
        (0x40000, "the printer is out of toner or ink"),
        (0x800, "the output tray is full"),
        (0x80, "the printer is offline"),
        (0x1, "the printer is paused"),
        (0x100000, "the printer needs attention"),
        (0x1000, "the printer is not available"),
    ]
    .iter()
    .find(|(bit, _)| status & bit != 0)
    .map(|(_, problem)| *problem)
}

/// A job's state, with the printer's problem when the job is stuck on an
/// unspecific error (or none) and the printer says what is wrong.
pub fn job_state_on(status: u32, text: Option<&str>, printer_status: u32) -> JobState {
    use job_status::*;
    let state = job_state(status, text);
    let specific = status & (PAPEROUT | OFFLINE | USER_INTERVENTION | BLOCKED_DEVQ) != 0;
    match (state, printer_problem(printer_status)) {
        (JobState::Pending { problem }, Some(cause)) if !specific => JobState::Pending {
            problem: Some(match problem {
                Some(p) if p != "the printer reported an error" => format!("{cause} ({p})"),
                _ => cause.to_owned(),
            }),
        },
        (state, _) => state,
    }
}

/// A printer's state from `PRINTER_INFO_2`'s `Status` and `Attributes`.
pub fn queue_state(status: u32, attributes: u32) -> QueueState {
    if status & STOPPED_STATUS != 0 || attributes & WORK_OFFLINE != 0 {
        QueueState::Stopped
    } else if status & BUSY_STATUS != 0 {
        QueueState::Processing
    } else {
        QueueState::Idle
    }
}

/// Ports that never reach paper: a file chosen in a dialog (no use to a
/// service), or `nul:`, which "printers" that send to an app use.
pub fn prints_to_file(port: &str) -> bool {
    ["PORTPROMPT:", "FILE:", "NUL:"]
        .iter()
        .any(|p| port.trim().eq_ignore_ascii_case(p))
}

/// The printers installed on this computer, local and network.
pub fn printers() -> Result<Vec<QueueInfo>, SpoolError> {
    #[cfg(windows)]
    return win::printers();
    #[cfg(not(windows))]
    Err(SpoolError::Unsupported)
}

/// One printer, by its Windows name.
pub fn printer(name: &str) -> Result<QueueInfo, SpoolError> {
    #[cfg(windows)]
    return win::printer(name);
    #[cfg(not(windows))]
    {
        let _ = name;
        Err(SpoolError::Unsupported)
    }
}

/// Prints `pdf` on the printer named `printer` and returns the spooler's job ID.
/// Blocking: run it off the async runtime.
pub fn print_pdf(
    renderer: &Renderer,
    printer: &str,
    pdf: &[u8],
    options: &PrintOptions<'_>,
) -> Result<u32, SpoolError> {
    #[cfg(windows)]
    return win::print_pdf(renderer, printer, pdf, options);
    #[cfg(not(windows))]
    {
        let _ = (renderer, printer, pdf, options);
        Err(SpoolError::Unsupported)
    }
}

/// How the job `job_id` on `printer` stands.
pub fn job(printer: &str, job_id: u32) -> Result<JobState, SpoolError> {
    #[cfg(windows)]
    return win::job(printer, job_id);
    #[cfg(not(windows))]
    {
        let _ = (printer, job_id);
        Err(SpoolError::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_job_status_bits() {
        use job_status::*;
        assert_eq!(job_state(PRINTED | DELETING, None), JobState::Printed);
        assert_eq!(job_state(COMPLETE, None), JobState::Printed);
        assert_eq!(job_state(DELETING, None), JobState::Canceled);
        assert_eq!(job_state(0, None), JobState::Pending { problem: None });
        assert_eq!(
            job_state(PAPEROUT | ERROR, Some("Tray 2 empty")),
            JobState::Pending {
                problem: Some("the printer is out of paper (Tray 2 empty)".into())
            }
        );
        assert_eq!(
            job_state(0, Some("  ")),
            JobState::Pending { problem: None }
        );
    }

    #[test]
    fn takes_the_reason_from_the_printer_when_the_job_says_only_error() {
        use job_status::*;
        assert_eq!(
            job_state_on(ERROR, None, 0x10),
            JobState::Pending {
                problem: Some("the printer is out of paper".into())
            }
        );
        assert_eq!(
            job_state_on(ERROR, None, 0),
            JobState::Pending {
                problem: Some("the printer reported an error".into())
            }
        );
        assert_eq!(job_state_on(PRINTED, None, 0x10), JobState::Printed);
        // The job's own specific reason wins.
        assert_eq!(
            job_state_on(OFFLINE, None, 0x10),
            JobState::Pending {
                problem: Some("the printer is offline".into())
            }
        );
    }

    #[test]
    fn reads_printer_status_bits() {
        assert_eq!(queue_state(0, 0), QueueState::Idle);
        assert_eq!(queue_state(0x400, 0), QueueState::Processing);
        assert_eq!(queue_state(0x80, 0), QueueState::Stopped);
        assert_eq!(queue_state(0, WORK_OFFLINE), QueueState::Stopped);
    }

    #[test]
    fn spots_file_ports() {
        assert!(prints_to_file("PORTPROMPT:"));
        assert!(prints_to_file("file:"));
        assert!(prints_to_file("nul:"));
        assert!(!prints_to_file("WSD-1234"));
        assert!(!prints_to_file("10.0.0.169"));
    }
}
