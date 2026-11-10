//! FPS and the fuller frame-time lines from [`diag::perf::Timing`].

use diag::perf::{FrameSummary, Overlay, Timing};

pub fn text(timing: &Timing, window: &WindowRate) -> String {
    match timing.overlay() {
        Overlay::Off => String::new(),
        Overlay::Fps => window.line.clone(),
        Overlay::Full => full(timing, window),
    }
}

#[derive(Clone, Debug, Default)]
pub struct WindowRate {
    pub line: String,
    frames: u32,
    span_ns: u64,
    last_ns: Option<u64>,
}

impl WindowRate {
    pub fn push(&mut self, now_ns: u64) {
        let interval = self.last_ns.map(|last| now_ns.saturating_sub(last));
        if interval.is_none_or(|interval| interval > 2_000_000_000) {
            self.frames = 0;
            self.span_ns = 0;
        } else {
            self.span_ns = self.span_ns.saturating_add(interval.unwrap_or(0));
            self.frames = self.frames.saturating_add(1);
            if self.span_ns >= 500_000_000 {
                let fps = self.frames as f64 * 1e9 / self.span_ns as f64;
                self.line = format!("{fps:.1} FPS");
                self.frames = 0;
                self.span_ns = 0;
            }
        }
        self.last_ns = Some(now_ns);
    }
}

fn full(timing: &Timing, window: &WindowRate) -> String {
    let summary = timing.summary();
    let mut lines = vec![window.line.clone()];
    lines.push(summary_line("period", &summary));
    if let Some(closed) = timing.closed_summary() {
        lines.push(summary_line("60s", &closed));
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
