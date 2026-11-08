//! Decode queued inputs into NV12 output slots. The `worker` in `ov_movie.c`.

use crate::movie::{Movie, Ready, FLAG_EOS};
use crate::movie_io::eos;
use crate::picture::i420_to_nv12_even;
use crate::Error;

pub fn pump(movie: &mut Movie) -> Result<(), Error> {
    while movie.started && !movie.pending.is_empty() && can_take(movie) {
        decode_one(movie)?;
    }
    Ok(())
}

fn can_take(movie: &Movie) -> bool {
    let pending = movie.pending.front().unwrap();
    let want = usize::from(pending.size > 0) + usize::from(eos(pending.flags) && !movie.eos_in);
    free_outputs(movie) >= want
}

fn free_outputs(movie: &Movie) -> usize {
    movie.held.iter().filter(|held| !**held).count()
}

fn free_slot(movie: &Movie) -> Option<usize> {
    movie.held.iter().position(|held| !*held)
}

fn decode_one(movie: &mut Movie) -> Result<(), Error> {
    let pending = movie.pending.pop_front().unwrap();
    let mut slot = None;
    if pending.size > 0 {
        slot = free_slot(movie);
        if let Some(index) = slot {
            movie.held[index] = true;
        }
    }
    let mut got = false;
    if pending.size > 0 {
        if let Some(picture) = movie.staged.pop_front() {
            if picture.width as i32 != movie.width || picture.height as i32 != movie.height {
                return Err(Error::Rejected("movie: VP9 frame layout differs from the configured size"));
            }
            let nv12 = i420_to_nv12_even(&picture);
            if let Some(index) = slot {
                movie.outputs[index][..nv12.len()].copy_from_slice(&nv12);
                movie.output_bytes[index] = nv12.len() as i32;
            }
            got = true;
            movie.stats.frames += 1;
            if !movie.format_sent {
                movie.format_sent = true;
            }
        } else {
            if let Some(index) = slot {
                movie.held[index] = false;
            }
            movie.stats.errors += 1;
            movie.last_error = crate::movie::Status::Error;
        }
    }
    movie.free_inputs.push(pending.index);
    if got {
        if let Some(index) = slot {
            movie.decoded.push_back(Ready { index: index as i32, flags: 0, time_us: pending.time_us });
        }
    }
    if pending.flags & FLAG_EOS != 0 && !movie.eos_in {
        movie.eos_in = true;
        if let Some(index) = free_slot(movie) {
            movie.held[index] = true;
            movie.output_bytes[index] = 0;
            movie.decoded.push_back(Ready { index: index as i32, flags: FLAG_EOS, time_us: pending.time_us });
        }
    }
    Ok(())
}
