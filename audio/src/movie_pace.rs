//! Present pacing. `release_due` and `movie_tick`.
//!
//! The clock starts at the first handed frame. Flush and stop clear it. A
//! presentation time that runs backwards, or jumps by more than a second, is a
//! seek or a loop that did not flush: the clock starts again at that frame.

use crate::Error;
use crate::movie::{FLAG_EOS, Movie, MovieHost, Ready, Stats};
use crate::movie_worker;

impl MovieHost {
    pub fn tick(&mut self, now_ns: u64) -> Result<(), Error> {
        let pace = self.pacing();
        for movie in self.movies_mut() {
            movie_worker::pump(movie)?;
            if movie.started {
                release_due(movie, now_ns, pace);
            }
        }
        Ok(())
    }

    pub fn stats(&self, guest_object: u64) -> Result<Stats, Error> {
        Ok(self
            .movies()
            .iter()
            .find(|movie| movie.guest == guest_object)
            .map(|movie| movie.stats)
            .unwrap_or_else(Stats::zero))
    }

    pub fn quiet(&self, guest_object: u64) -> Result<bool, Error> {
        let Some(movie) = self
            .movies()
            .iter()
            .find(|movie| movie.guest == guest_object)
        else {
            return Ok(true);
        };
        Ok(movie.pending.is_empty() || !movie.started)
    }
}

fn release_due(movie: &mut Movie, now: u64, pace: bool) {
    if movie.decoded.is_empty() {
        return;
    }
    if !pace {
        let count = movie.decoded.len() as u64;
        movie.ready.extend(movie.decoded.drain(..));
        movie.stats.handed += count;
        return;
    }
    reanchor_on_jump(movie, now);
    while movie.decoded.len() > 1
        && movie.t0 != 0
        && movie.decoded[0].flags & FLAG_EOS == 0
        && movie.decoded[1].flags & FLAG_EOS == 0
        && !pace_jump(movie.decoded[0].time_us, movie.decoded[1].time_us)
    {
        let due = due_at(movie, &movie.decoded[0]);
        let next = due_at(movie, &movie.decoded[1]);
        if now < next || now.saturating_sub(due) <= (next - due) * 3 / 2 {
            break;
        }
        let dropped = movie.decoded[0];
        movie.held[dropped.index as usize] = false;
        movie.last_pts = dropped.time_us;
        movie.stats.dropped += 1;
        movie.decoded.pop_front();
    }
    let frame = movie.decoded[0];
    if frame.flags & FLAG_EOS == 0 {
        if movie.t0 == 0 {
            movie.t0 = now;
            movie.pts0 = frame.time_us;
        }
        if now < due_at(movie, &frame) {
            return;
        }
        movie.last_pts = frame.time_us;
    }
    movie.decoded.pop_front();
    movie.ready.push_back(frame);
    movie.stats.handed += 1;
}

/// Longest gap between consecutive frames that is still one run, in microseconds.
const MAX_SAME_RUN_GAP_US: i64 = 1_000_000;

fn reanchor_on_jump(movie: &mut Movie, now: u64) {
    let head = movie.decoded[0];
    if movie.t0 != 0 && head.flags & FLAG_EOS == 0 && pace_jump(movie.last_pts, head.time_us) {
        movie.t0 = now;
        movie.pts0 = head.time_us;
    }
}

fn pace_jump(prev_pts: i64, pts: i64) -> bool {
    pts < prev_pts || pts.saturating_sub(prev_pts) > MAX_SAME_RUN_GAP_US
}

fn due_at(movie: &Movie, frame: &Ready) -> u64 {
    let mut ahead = frame.time_us - movie.pts0;
    if ahead < 0 {
        ahead = 0;
    }
    movie.t0 + ahead as u64 * 1000
}
