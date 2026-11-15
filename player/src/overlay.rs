//! Host present-completion HUD and the retained detailed performance log lines.

use diag::perf::{FrameSummary, Overlay, Timing};
mod progress;
mod system;
use crate::PresentSample;
use std::time::Instant;

#[derive(Default)]
pub struct Metrics {
    system: system::System,
    movie: progress::Progress,
    vram: Option<[u64; 2]>,
    pipelines: Option<[u64; 2]>,
    capture_only: bool,
    gpu_frame_ms: Option<f64>,
    renderer_at: Option<Instant>,
    host_refresh: WindowRate,
    waits_ms: [f64; 3],
}

impl Metrics {
    pub fn movie_state(&mut self, source: u64, state: crate::MovieState) {
        self.movie.state(source, state);
    }
    pub fn overlay_presented(&mut self) {
        self.host_refresh.push();
    }
    pub fn movie_picture(&mut self, source: u64, sequence: u64, pts_ns: i64) {
        self.movie.picture(source, sequence, pts_ns);
    }
    pub fn sample_system(&mut self) {
        self.system.sample();
    }

    pub fn presented(&mut self, sample: &PresentSample) {
        self.renderer_at = Some(Instant::now());
        self.waits_ms = [
            sample.replay_ns,
            sample.acquire_ns.saturating_add(sample.present_ns),
            sample.gpu_ns,
        ]
        .map(|ns| ns as f64 / 1e6);
        self.vram = sample.vram_usage_budget;
        self.pipelines = sample.native_pipelines;
        self.capture_only = sample.preparation_capture_only;
        self.gpu_frame_ms = sample.gpu_frame_ns.map(|ns| ns as f64 / 1e6);
    }
}

pub fn text(timing: &Timing, window: &WindowRate, metrics: &Metrics, frames: u64) -> String {
    match timing.overlay() {
        Overlay::Off => String::new(),
        Overlay::Fps => window.line(),
        Overlay::Full => full(timing, window, metrics, frames),
    }
}

#[derive(Clone, Debug, Default)]
pub struct WindowRate {
    recent: progress::Recent,
    frames: u64,
}

impl WindowRate {
    fn line(&self) -> String {
        let Some(age) = self.recent.age() else {
            return "Guest presents\tNot observed".into();
        };
        if age >= 2.0 {
            return format!("Guest presents\tStalled, age {age:.1}s");
        }
        match self.recent.rate() {
            Some((_, fps)) => format!("Guest presents\t{fps:.1} fps, age {age:.1}s"),
            None => format!("Guest presents\tMeasuring, age {age:.1}s"),
        }
    }

    pub fn push(&mut self) {
        self.frames = self.frames.saturating_add(1);
        self.recent.push(0, self.frames);
    }
}

pub fn live(window: &WindowRate, metrics: &Metrics) -> String {
    let mut line = window.line();
    if let Some(movie) = metrics.movie.line() {
        line.push_str(" | ");
        line.push_str(&movie);
    }
    line.replace('\t', ": ")
}

fn full(timing: &Timing, window: &WindowRate, metrics: &Metrics, frames: u64) -> String {
    let mut lines = vec![window.line()];
    if let Some(movie) = metrics.movie.line() {
        lines.push(movie);
    }
    if let Some((_, hz)) = metrics.host_refresh.recent.rate() {
        lines.push(format!("HUD refresh\t{hz:.1} Hz"));
    }
    if let Some(cpu) = metrics.system.cpu_percent {
        lines.push(format!("CPU (total)\t{cpu:.1}%"));
    }
    if let Some(rss) = metrics.system.rss_kib {
        lines.push(format!("RAM\t{:.2} GiB", rss as f64 / 1048576.0));
    }
    if let Some(at) = metrics.renderer_at {
        lines.push(format!(
            "Renderer sample\t{:.1}s ago",
            at.elapsed().as_secs_f64()
        ));
    }
    if let Some(frame) = timing.last_frame() {
        lines.push(format!(
            "Last frame\t{:.1} ms",
            frame.interval.get() as f64 / 1e6
        ));
    }
    if let Some([used, budget]) = metrics.vram {
        lines.push(format!(
            "VRAM\t{:.1} / {:.1} GiB",
            used as f64 / 1073741824.0,
            budget as f64 / 1073741824.0
        ));
    }
    if let Some(ms) = metrics.gpu_frame_ms {
        lines.push(format!("Last GPU span\t{ms:.1} ms"));
    } else {
        lines.push("Last GPU span\tUnavailable".into());
    }
    if metrics.renderer_at.is_some() {
        let [replay, wsi, wait] = metrics.waits_ms;
        lines.push(format!(
            "Replay / WSI / wait\t{replay:.1} / {wsi:.1} / {wait:.1} ms"
        ));
    }
    if frames > 0 {
        if let Some([compute, graphics]) = metrics.pipelines {
            let status = if metrics.capture_only {
                format!("{compute} compute / {graphics} graphics captured")
            } else {
                format!("{compute} compute / {graphics} graphics installed")
            };
            lines.push(format!("Pipelines\t{status}"));
        }
    }
    lines.join("\n")
}

pub fn summary_line(tag: &str, summary: &FrameSummary) -> String {
    let frames = summary.frames;
    let mean = summary.mean_interval.get();
    let fps = if mean == 0 { 0.0 } else { 1e9 / mean as f64 };
    let low = summary.low_1pct.get();
    let low_fps = if low == 0 { 0.0 } else { 1e9 / low as f64 };
    format!(
        "frametime: {tag}: {frames} frames, mean {fps:.1} fps, 1% low {low_fps:.1} fps, over 25 ms {}, 50 ms {}, 100 ms {}",
        summary.over_25ms, summary.over_50ms, summary.over_100ms
    )
}

pub fn worst_lines(summary: &FrameSummary) -> Vec<String> {
    summary
        .worst
        .into_iter()
        .flatten()
        .map(|frame| {
            format!(
                "frametime:   worst frame {}: {:.1} ms, acquire+present {:.1} ms, GPU wait {:.1} ms, replay {:.1} ms",
                frame.frame.get(),
                frame.interval.get() as f64 / 1e6,
                frame.waits[diag::perf::WaitKind::Pace.index()].get() as f64 / 1e6,
                frame.waits[diag::perf::WaitKind::Fence.index()].get() as f64 / 1e6,
                frame.replay.get() as f64 / 1e6
            )
        })
        .collect()
}

pub fn overlay_mode(value: &str) -> Overlay {
    match value {
        "fps" => Overlay::Fps,
        "full" => Overlay::Full,
        _ => Overlay::Off,
    }
}
