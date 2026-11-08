//! Start and stop a performance log, then write it beside the executable.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use diag::perf::{FrameSummary, Timing};

use crate::overlay;

pub struct PerfLog {
    active: bool,
    lines: Vec<String>,
    path: PathBuf,
    status: String,
    seen_frames: Option<u64>,
}

impl PerfLog {
    pub fn new() -> Self {
        Self {
            active: false,
            lines: Vec::new(),
            path: log_path(),
            status: "idle".into(),
            seen_frames: None,
        }
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn start(&mut self) {
        self.active = true;
        self.lines.clear();
        self.seen_frames = None;
        self.status = "recording".into();
    }

    pub fn note(&mut self, timing: &Timing) {
        if !self.active {
            return;
        }
        if let Some(closed) = timing.closed_summary() {
            if self.seen_frames != Some(closed.frames) {
                self.seen_frames = Some(closed.frames);
                self.push_summary("60 s", &closed);
            }
        }
    }

    pub fn stop(&mut self, timing: &Timing) -> bool {
        if self.active {
            self.push_summary("stop", &timing.summary());
        }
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
        self.lines.extend(overlay::worst_lines(summary));
    }
}

fn log_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("perf-log.txt")))
        .unwrap_or_else(|| PathBuf::from("perf-log.txt"))
}

fn write_log(path: &Path, lines: &[String]) -> Result<(), ()> {
    let mut file = File::create(path).map_err(|_| ())?;
    for line in lines {
        writeln!(file, "{line}").map_err(|_| ())?;
    }
    file.sync_all().map_err(|_| ())
}
