//! Decode queued inputs into NV12 output slots. The `worker` in `ov_movie.c`.

use crate::Error;
use crate::movie::{FLAG_EOS, Movie, Ready};
use crate::movie_io::eos;
use crate::picture::i420_to_nv12_even;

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

fn input_bytes(movie: &Movie, index: i32, offset: i32, size: i32) -> Vec<u8> {
    let Some(input) = movie.inputs.get(index as usize) else {
        return Vec::new();
    };
    let start = offset.max(0) as usize;
    let end = start.saturating_add(size.max(0) as usize).min(input.len());
    input.get(start..end).unwrap_or(&[]).to_vec()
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
        let staged = movie.staged.pop_front();
        let decoded = if staged.is_none() {
            let bytes = input_bytes(movie, pending.index, pending.offset, pending.size);
            match movie.vp9.as_mut() {
                Some(engine) => Some(engine.decode(&bytes)?),
                None => None,
            }
        } else {
            None
        };
        let failed =
            staged.is_none() && matches!(decoded, Some(crate::vp9_decode::Shown::Failed) | None);
        let picture = if let Some(picture) = staged {
            Some(picture)
        } else if let Some(crate::vp9_decode::Shown::Picture(picture)) = decoded {
            Some(picture)
        } else {
            None
        };
        if let Some(picture) = picture {
            if picture.width as i32 != movie.width || picture.height as i32 != movie.height {
                return Err(Error::Rejected(
                    "movie: VP9 frame layout differs from the configured size",
                ));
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
        } else if let Some(index) = slot {
            movie.held[index] = false;
            if failed {
                movie.stats.errors += 1;
                movie.last_error = crate::movie::Status::Error;
            }
        }
    }
    movie.free_inputs.push(pending.index);
    if got {
        if let Some(index) = slot {
            movie.decoded.push_back(Ready {
                index: index as i32,
                flags: 0,
                time_us: pending.time_us,
            });
        }
    }
    if pending.flags & FLAG_EOS != 0 && !movie.eos_in {
        movie.eos_in = true;
        if let Some(index) = free_slot(movie) {
            movie.held[index] = true;
            movie.output_bytes[index] = 0;
            movie.decoded.push_back(Ready {
                index: index as i32,
                flags: FLAG_EOS,
                time_us: pending.time_us,
            });
        }
    }
    Ok(())
}
