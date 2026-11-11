//! Actual media progress: distinct pictures delivered to guest memory, not
//! decoder work queued or host presents of the same movie picture.
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Progress {
    last: Option<(u64, u64, i64, Instant)>,
    window: Option<(i64, Instant, u32)>,
    speed: Option<(f64, f64)>,
}

impl Progress {
    pub fn picture(&mut self, source: u64, sequence: u64, pts_ns: i64) {
        if pts_ns < 0 {
            return;
        }
        let now = Instant::now();
        if let Some((old_source, old_sequence, old_pts, at)) = self.last {
            if source == old_source && sequence == old_sequence && pts_ns == old_pts {
                return;
            }
            if source != old_source
                || pts_ns < old_pts
                || pts_ns - old_pts > 5_000_000_000
                || now.duration_since(at) > Duration::from_secs(2)
            {
                self.window = None;
                self.speed = None;
            }
        }
        self.last = Some((source, sequence, pts_ns, now));
        let (first_pts, first_at, count) = self.window.get_or_insert((pts_ns, now, 0));
        *count += 1;
        let elapsed = now.duration_since(*first_at).as_secs_f64();
        if elapsed >= 0.5 {
            let progress = pts_ns - *first_pts;
            if progress > 0 && self.speed.is_none() {
                eprintln!(
                    "hud: guest-delivered movie progress source={source:#x} pts_delta_ns={progress} wall_s={elapsed:.6} speed_percent={:.2} picture_fps={:.3}; distinct decoded pictures copied to guest, not host presents",
                    progress as f64 / 1e9 / elapsed * 100.0,
                    (*count - 1) as f64 / elapsed
                );
            }
            // Repeated/missing timestamps do not establish a simulation speed.
            self.speed = (progress > 0).then(|| {
                (
                    progress as f64 / 1e9 / elapsed * 100.0,
                    (*count - 1) as f64 / elapsed,
                )
            });
            self.window = Some((pts_ns, now, 1));
        }
    }

    pub fn current(&self) -> Option<(f64, f64)> {
        self.last
            .filter(|(_, _, _, at)| at.elapsed() < Duration::from_secs(2))
            .and(self.speed)
    }
}
