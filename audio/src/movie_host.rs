//! The process-wide list of host movie decoders.

use crate::Error;
use crate::movie::{GuestFns, MAX_MOVIES, Movie};

/// Presenting guest supplies `now_ns` to [`MovieHost::tick`].
#[derive(Debug)]
pub struct MovieHost {
    pace: bool,
    guest: Option<GuestFns>,
    movies: Vec<Movie>,
}

impl MovieHost {
    pub fn new() -> Self {
        Self {
            pace: true,
            guest: None,
            movies: Vec::new(),
        }
    }

    pub const fn pace(&self) -> bool {
        self.pace
    }
    pub fn set_pace(&mut self, on: bool) {
        self.pace = on;
    }
    pub fn set_guest(&mut self, guest: GuestFns) {
        self.guest = Some(guest);
    }
    pub fn guest(&self) -> Option<&GuestFns> {
        self.guest.as_ref()
    }

    pub fn open(&mut self, guest: u64) -> Result<(), Error> {
        if self.movies.iter().any(|movie| movie.guest == guest) {
            return Err(Error::Rejected("movie: decoder object constructed twice"));
        }
        if self.movies.len() >= MAX_MOVIES {
            return Err(Error::Rejected("movie: more than 16 live decoders"));
        }
        self.movies.push(Movie::new(guest));
        Ok(())
    }

    pub fn movie_mut(&mut self, guest: u64) -> Option<&mut Movie> {
        self.movies.iter_mut().find(|movie| movie.guest == guest)
    }

    pub(crate) fn movies_mut(&mut self) -> &mut [Movie] {
        &mut self.movies
    }
    pub(crate) fn movies(&self) -> &[Movie] {
        &self.movies
    }
    pub(crate) fn pacing(&self) -> bool {
        self.pace
    }
}
