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

    pub fn rate(&self) -> Option<(f64, f64)> {
        let now = Instant::now();
        let &(first, value, count) = self.samples.front()?;
        let &(_, last_value, last_count) = self.samples.back()?;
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
    last: Option<(u64, u64, i64)>,
    recent: Recent,
    count: u64,
}

impl Progress {
    pub fn picture(&mut self, source: u64, sequence: u64, pts_ns: i64) {
        if pts_ns < 0 {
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

    pub fn line(&self) -> String {
        let Some(age) = self.recent.age() else {
            return "Movie delivery\tNot observed".into();
        };
        if age >= 2.0 {
            return format!("Movie delivery\tStalled, PTS age {age:.1}s");
        }
        match self.recent.rate() {
            Some((ns, fps)) => format!(
                "Movie delivery\t{:.1}% / {fps:.1} fps, PTS age {age:.1}s",
                ns / 1e7
            ),
            None => format!("Movie delivery\tMeasuring, PTS age {age:.1}s"),
        }
    }
}
