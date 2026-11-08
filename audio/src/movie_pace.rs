//! Present pacing. `release_due` and `movie_tick`.

use crate::movie::{Movie, MovieHost, Ready, Stats, FLAG_EOS};
use crate::movie_worker;
use crate::Error;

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
    while movie.decoded.len() > 1
        && movie.t0 != 0
        && movie.decoded[0].flags & FLAG_EOS == 0
        && movie.decoded[1].flags & FLAG_EOS == 0
    {
        let due = due_at(movie, &movie.decoded[0]);
        let next = due_at(movie, &movie.decoded[1]);
        if now < next || now.saturating_sub(due) <= (next - due) * 3 / 2 {
            break;
        }
        movie.held[movie.decoded[0].index as usize] = false;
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
    }
    movie.decoded.pop_front();
    movie.ready.push_back(frame);
    movie.stats.handed += 1;
}

fn due_at(movie: &Movie, frame: &Ready) -> u64 {
    let mut ahead = frame.time_us - movie.pts0;
    if ahead < 0 {
        ahead = 0;
    }
    movie.t0 + ahead as u64 * 1000
}

#[cfg(test)]
mod tests {
    use crate::movie::{MovieHost, Status};
    use crate::picture::I420;

    #[test]
    fn first_frame_is_due_immediately() {
        let mut host = MovieHost::new();
        host.open(7).unwrap();
        let movie = host.movie_mut(7).unwrap();
        assert_eq!(
            movie.configure("video/x-vnd.on2.vp9", 2, 2).unwrap(),
            Status::Ok
        );
        movie.start().unwrap();
        let input = movie.acquire_input().unwrap();
        movie.show(I420::solid(2, 2, 9, 1, 2));
        movie.send_input(input.index, 0, 1, 0, 0).unwrap();
        host.tick(1_000).unwrap();
        let output = host.movie_mut(7).unwrap().acquire_output().unwrap();
        assert_eq!(output.status, Status::Ok);
        assert_eq!(output.index, 0);
        assert_eq!(
            host.movie_mut(7).unwrap().output(0).unwrap(),
            &[9, 9, 9, 9, 1, 2]
        );
    }
}
