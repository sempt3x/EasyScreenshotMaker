//! Latency measurement for the capture pipeline.

use std::time::Instant;

/// Start time of one capture (hotkey press or menu action); every phase is
/// logged relative to it under the `latency` target.
#[derive(Debug, Clone, Copy)]
pub struct CaptureClock {
    start: Instant,
}

impl CaptureClock {
    /// Starts measuring now.
    pub fn start() -> Self {
        Self {
            start: Instant::now(),
        }
    }

    /// Milliseconds since the capture was triggered.
    pub fn elapsed_ms(&self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.0
    }

    /// Logs that `phase` was reached.
    pub fn mark(&self, phase: &str) {
        tracing::info!(target: "latency", "{phase}: {:.1} ms", self.elapsed_ms());
    }
}
