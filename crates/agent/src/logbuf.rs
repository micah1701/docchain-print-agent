//! The latest log lines, kept in memory for the tray app's log view: a
//! `tracing` layer beside the console or file output.

use std::collections::VecDeque;
use std::fmt::Write;
use std::sync::{Arc, Mutex};

use docchain_ipc::LogLine;
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, Layer};

use crate::time::now_iso;

/// The most lines one request returns.
const PAGE: usize = 500;

#[derive(Clone)]
pub struct LogBuffer {
    inner: Arc<Mutex<Inner>>,
}

struct Inner {
    lines: VecDeque<LogLine>,
    capacity: usize,
    next: u64,
}

impl LogBuffer {
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                lines: VecDeque::with_capacity(capacity),
                capacity,
                next: 1,
            })),
        }
    }

    pub fn push(&self, level: &str, message: String) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let seq = inner.next;
        inner.next += 1;
        if inner.lines.len() == inner.capacity {
            inner.lines.pop_front();
        }
        inner.lines.push_back(LogLine {
            seq,
            at: now_iso(),
            level: level.to_owned(),
            message,
        });
    }

    /// Lines with a sequence number above `after`, oldest first, at most 500.
    pub fn after(&self, after: u64) -> Vec<LogLine> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .lines
            .iter()
            .filter(|l| l.seq > after)
            .take(PAGE)
            .cloned()
            .collect()
    }
}

#[derive(Default)]
struct Message(String);

impl Visit for Message {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.0, "{value:?}");
        } else {
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.0.push_str(value);
        } else {
            let _ = write!(self.0, " {}={value}", field.name());
        }
    }
}

impl<S: Subscriber> Layer<S> for LogBuffer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut message = Message::default();
        event.record(&mut message);
        self.push(
            &event.metadata().level().to_string().to_lowercase(),
            message.0,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::layer::SubscriberExt;

    #[test]
    fn keeps_the_latest_lines_with_sequence_numbers() {
        let log = LogBuffer::new(3);
        let subscriber = tracing_subscriber::registry().with(log.clone());
        tracing::subscriber::with_default(subscriber, || {
            for n in 1..=5 {
                tracing::info!(printer = "HP", "line {n}");
            }
        });
        let lines = log.after(0);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].seq, 3);
        assert_eq!(lines[0].message, "line 3 printer=HP");
        assert_eq!(lines[0].level, "info");
        assert_eq!(log.after(4).len(), 1);
    }
}
