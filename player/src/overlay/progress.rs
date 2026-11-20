//! Guest delivery progress over host wall time, including time without events.
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const WINDOW: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Default)]
pub(super) struct Recent {
    samples: VecDeque<(Instant, u64, u64)>,
}

impl Recent {
    pub fn push(&mut self, value: u64, count: u64) {
        let now = Instant::now();
        self.samples.push_back((now, value, count));
        // Retain the event immediately before the window for its baseline.
        while self.samples.len() > 2 && now.duration_since(self.samples[1].0) > WINDOW {
            self.samples.pop_front();
        }
    }

    pub fn age(&self) -> Option<f64> {
        self.samples
            .back()
            .map(|(at, _, _)| at.elapsed().as_secs_f64())
    }

    /// Full gaps ending in the window, plus the open gap since the last event.
    pub fn worst_gap(&self) -> Option<Duration> {
        let now = Instant::now();
        let mut later = self.samples.iter().rev();
        let &(last, _, _) = later.next()?;
        let mut worst = now.duration_since(last);
        for (&(end, _, _), &(start, _, _)) in self.samples.iter().rev().zip(later) {
            if now.duration_since(end) >= WINDOW {
                break;
            }
            worst = worst.max(end.duration_since(start));
        }
        Some(worst)
    }

    pub fn rate(&self) -> Option<(f64, f64)> {
        let now = Instant::now();
        let &(last, last_value, last_count) = self.samples.back()?;
        if now.duration_since(last) >= WINDOW {
            return Some((0.0, 0.0));
        }
        let &(first, value, count) = self
            .samples
            .iter()
            .rev()
            .find(|(at, _, _)| now.duration_since(*at) >= WINDOW)
            .or_else(|| self.samples.front())?;
        let wall = now.duration_since(first).as_secs_f64();
        (wall >= 0.5).then(|| {
            (
                last_value.saturating_sub(value) as f64 / wall,
                last_count.saturating_sub(count) as f64 / wall,
            )
        })
    }
}

#[derive(Default)]
pub(super) struct Progress {
    source: Option<u64>,
    state: Option<crate::MovieState>,
    started: Option<Instant>,
    last: Option<(u64, u64, i64)>,
    recent: Recent,
    count: u64,
}

impl Progress {
    pub fn state(&mut self, source: u64, state: crate::MovieState) {
        if self.source.is_some_and(|current| source < current) {
            return;
        }
        let was_active = self.active();
        if self.source != Some(source)
            || (!was_active
                && matches!(
                    state,
                    crate::MovieState::Active | crate::MovieState::Draining
                ))
        {
            self.last = None;
            self.recent = Recent::default();
            self.count = 0;
            self.started = Some(Instant::now());
        }
        self.source = Some(source);
        self.state = Some(state);
    }

    fn active(&self) -> bool {
        matches!(
            self.state,
            Some(crate::MovieState::Active | crate::MovieState::Draining)
        )
    }

    pub fn picture(&mut self, source: u64, sequence: u64, pts_ns: i64) {
        if !self.active() || self.source != Some(source) || pts_ns < 0 {
            return;
        }
        if let Some((old_source, old_sequence, old_pts)) = self.last {
            if source == old_source && (sequence == old_sequence || pts_ns == old_pts) {
                return;
            }
            if source != old_source || pts_ns < old_pts || pts_ns - old_pts > 5_000_000_000 {
                self.recent = Recent::default();
                self.count = 0;
            }
        } else {
            eprintln!(
                "hud: guest-delivered movie progress source={source:#x}; distinct pictures copied to guest memory, not rendered-image cadence"
            );
        }
        self.last = Some((source, sequence, pts_ns));
        self.count += 1;
        self.recent.push(pts_ns as u64, self.count);
    }

    pub fn line(&self) -> Option<String> {
        if !self.active() {
            return None;
        }
        let label = if self.state == Some(crate::MovieState::Draining) {
            "Movie drain"
        } else {
            "Movie delivery"
        };
        let Some(age) = self.recent.age() else {
            let age = self.started.map_or(0.0, |at| at.elapsed().as_secs_f64());
            return Some(format!("{label}\tWaiting for picture, {age:.1}s"));
        };
        if age >= 2.0 {
            return Some(format!("{label}\tStalled, PTS age {age:.1}s"));
        }
        Some(match self.recent.rate() {
            Some((ns, fps)) => format!(
                "{label}\t{:.1}% / {fps:.1} fps, PTS age {age:.1}s",
                ns / 1e7
            ),
            None => format!("{label}\tMeasuring, PTS age {age:.1}s"),
        })
    }
}
