//! Start and stop a performance log, then write it beside the executable.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::timing::{FrameSummary, Timing};

use crate::overlay;

pub struct PerfLog {
    pub native: bool,
    active: bool,
    lines: Vec<String>,
    path: PathBuf,
    status: String,
    seen_summary: Option<FrameSummary>,
}

impl PerfLog {
    pub fn new(path: PathBuf) -> Self {
        Self {
            native: false,
            active: false,
            lines: Vec::new(),
            path,
            status: "idle".into(),
            seen_summary: None,
        }
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn start(&mut self) {
        self.active = true;
        self.lines.clear();
        self.lines.push(if self.native {
            "Measured: guest present intervals and swapchain acquisition + presentation."
        } else {
            "Measured: guest present intervals, swapchain acquisition + presentation, legacy GPU wait and command replay."
        }.into());
        self.seen_summary = None;
        self.status = "recording".into();
    }

    pub fn note(&mut self, timing: &Timing) {
        if !self.active {
            return;
        }
        if let Some(closed) = timing.closed_summary() {
            if self.seen_summary != Some(closed) {
                self.seen_summary = Some(closed);
                self.push_summary("60 s", &closed);
            }
        }
    }

    pub fn stop(&mut self, timing: &Timing) -> bool {
        if !self.active {
            return false;
        }
        self.push_summary("stop", &timing.summary());
        self.active = false;
        match write_log(&self.path, &self.lines) {
            Ok(()) => {
                self.status = "saved".into();
                true
            }
            Err(()) => {
                self.status = "save failed".into();
                false
            }
        }
    }

    fn push_summary(&mut self, tag: &str, summary: &FrameSummary) {
        self.lines.push(overlay::summary_line(tag, summary));
        self.lines
            .extend(overlay::worst_lines(summary, self.native));
    }
}

fn write_log(path: &Path, lines: &[String]) -> Result<(), ()> {
    let mut file = File::create(path).map_err(|_| ())?;
    for line in lines {
        writeln!(file, "{line}").map_err(|_| ())?;
    }
    file.sync_all().map_err(|_| ())
}
