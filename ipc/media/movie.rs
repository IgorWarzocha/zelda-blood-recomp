//! `movie::Decoder` status replies from `runtime/ov_movie.c`.
//!
//! A VP9 buffer-mode decoder is answered here. Any other type is left to the
//! guest library. Picture bytes are not produced: libvpx is not linked. The
//! status codes around configure, start, and buffer indexes match the C override.

use crate::Error;

pub const ST_OK: u32 = 0;
pub const ST_ERROR: u32 = 0x1000;
pub const ST_NULL: u32 = 0x100b;
pub const ST_NO_OUTPUT: u32 = 0x100e;
pub const ST_NO_INPUT: u32 = 0x1011;
pub const ST_UNSUPPORTED: u32 = 0x2001;
pub const ST_NOT_CONFIGURED: u32 = 0x2002;
pub const TYPE_VP9: i32 = 3;
pub const MODE_BUFFER: i32 = 1;
pub const FORMAT_NV12: i32 = 4;
pub const FLAG_EOS: u32 = 4;
pub const IN_BUFS: usize = 4;
pub const IN_CAP: i32 = 2 << 20;
const MAX_MOVIES: usize = 16;

#[derive(Clone, Copy, Debug)]
pub struct MediaFormat<'a> {
    pub mime: Option<&'a str>,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputFormat {
    pub mime: &'static str,
    pub width: i32,
    pub height: i32,
    pub stride: i32,
    pub slice_height: i32,
    pub color_format: i32,
    pub crop_right: i32,
    pub crop_bottom: i32,
    pub nv12_uv_offset: i32,
}

pub enum Constructed {
    Host,
    Library,
}

struct Ready {
    index: i32,
    flags: u32,
    time: i64,
}

struct Movie {
    guest: u64,
    format: i32,
    configured: bool,
    started: bool,
    width: i32,
    height: i32,
    in_free: Vec<i32>,
    pending: usize,
    ready: Vec<Ready>,
    eos_in: bool,
    last_error: u32,
}

pub struct Movies {
    host: bool,
    decoders: Vec<Movie>,
}

impl Movies {
    pub fn install(host: bool) -> Self {
        Self {
            host,
            decoders: Vec::new(),
        }
    }

    pub fn construct(
        &mut self,
        guest: u64,
        kind: i32,
        format: i32,
        mode: i32,
    ) -> Result<Constructed, Error> {
        if kind != TYPE_VP9 || mode != MODE_BUFFER || !self.host {
            return Ok(Constructed::Library);
        }
        if self.decoders.iter().any(|movie| movie.guest == guest) {
            return Err(Error::Fatal("movie: decoder object constructed twice"));
        }
        if self.decoders.len() == MAX_MOVIES {
            return Err(Error::Fatal("movie: more than 16 live decoders"));
        }
        self.decoders.push(Movie {
            guest,
            format,
            configured: false,
            started: false,
            width: 0,
            height: 0,
            in_free: Vec::new(),
            pending: 0,
            ready: Vec::new(),
            eos_in: false,
            last_error: 0,
        });
        Ok(Constructed::Host)
    }

    pub fn configure(&mut self, guest: u64, format: Option<MediaFormat<'_>>) -> Result<u32, Error> {
        let Some(movie) = self.find_mut(guest) else {
            return Ok(ST_ERROR);
        };
        let Some(format) = format else {
            return Ok(ST_NULL);
        };
        if movie.format != FORMAT_NV12 {
            return Ok(ST_UNSUPPORTED);
        }
        let mime_ok = format.mime == Some("video/x-vnd.on2.vp9");
        let even = format.width > 0
            && format.height > 0
            && format.width <= 8192
            && format.height <= 8192
            && format.width % 2 == 0
            && format.height % 2 == 0;
        if !mime_ok || !even {
            return Ok(ST_UNSUPPORTED);
        }
        movie.width = format.width;
        movie.height = format.height;
        movie.configured = true;
        movie.last_error = 0;
        reset_queues(movie);
        Ok(ST_OK)
    }

    pub fn start(&mut self, guest: u64) -> u32 {
        let Some(movie) = self.find_mut(guest) else {
            return ST_ERROR;
        };
        if !movie.configured {
            return ST_NOT_CONFIGURED;
        }
        movie.started = true;
        ST_OK
    }

    pub fn output_format(&self, guest: u64) -> Result<OutputFormat, u32> {
        let Some(movie) = self.find(guest) else {
            return Err(ST_ERROR);
        };
        if !movie.configured {
            return Err(ST_ERROR);
        }
        Ok(OutputFormat {
            mime: "video/raw",
            width: movie.width,
            height: movie.height,
            stride: movie.width,
            slice_height: movie.height,
            color_format: 21,
            crop_right: movie.width - 1,
            crop_bottom: movie.height - 1,
            nv12_uv_offset: movie.width * movie.height,
        })
    }

    pub fn output_size(&self, guest: u64) -> Result<(i32, i32), u32> {
        let Some(movie) = self.find(guest) else {
            return Err(ST_ERROR);
        };
        let size = if movie.configured {
            movie.width * movie.height * 3 / 2
        } else {
            0
        };
        Ok((size, 1))
    }

    pub fn acquire_input(&mut self, guest: u64) -> Result<(i32, i32), u32> {
        let Some(movie) = self.find_mut(guest) else {
            return Err(ST_ERROR);
        };
        if !(movie.started && !movie.in_free.is_empty()) {
            return Err(ST_NO_INPUT);
        }
        let index = movie.in_free.remove(0);
        Ok((index, movie.in_free.len() as i32))
    }

    pub fn send_input(
        &mut self,
        guest: u64,
        index: i32,
        offset: i32,
        size: i32,
        time: i64,
        flags: u32,
    ) -> u32 {
        let Some(movie) = self.find_mut(guest) else {
            return ST_ERROR;
        };
        if !(0..IN_BUFS as i32).contains(&index)
            || offset < 0
            || size < 0
            || offset as i64 + size as i64 > i64::from(IN_CAP)
        {
            return ST_ERROR;
        }
        let _ = (time, flags);
        if !movie.started || movie.pending == IN_BUFS {
            return ST_ERROR;
        }
        if movie.eos_in {
            movie.in_free.push(index);
            return ST_OK;
        }
        movie.pending += 1;
        ST_OK
    }

    pub fn acquire_output(&mut self, guest: u64) -> Result<(i32, i64, u32, i32), u32> {
        let Some(movie) = self.find_mut(guest) else {
            return Err(ST_ERROR);
        };
        if movie.ready.is_empty() {
            return Err(ST_NO_OUTPUT);
        }
        let ready = movie.ready.remove(0);
        Ok((
            ready.index,
            ready.time,
            ready.flags,
            movie.ready.len() as i32,
        ))
    }

    pub fn last_error(&self, guest: u64) -> u32 {
        self.find(guest)
            .map(|movie| movie.last_error)
            .unwrap_or(ST_ERROR)
    }

    fn find(&self, guest: u64) -> Option<&Movie> {
        self.decoders.iter().find(|movie| movie.guest == guest)
    }

    fn find_mut(&mut self, guest: u64) -> Option<&mut Movie> {
        self.decoders.iter_mut().find(|movie| movie.guest == guest)
    }
}

fn reset_queues(movie: &mut Movie) {
    movie.in_free = (0..IN_BUFS as i32).collect();
    movie.pending = 0;
    movie.ready.clear();
    movie.eos_in = false;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configure_and_input_follow_the_c_status_codes() {
        let mut movies = Movies::install(true);
        assert!(matches!(
            movies.construct(1, 1, FORMAT_NV12, MODE_BUFFER).unwrap(),
            Constructed::Library
        ));
        movies
            .construct(1, TYPE_VP9, FORMAT_NV12, MODE_BUFFER)
            .unwrap();
        assert_eq!(movies.configure(1, None).unwrap(), ST_NULL);
        let bad = MediaFormat {
            mime: Some("video/x-vnd.on2.vp9"),
            width: 1,
            height: 2,
        };
        assert_eq!(movies.configure(1, Some(bad)).unwrap(), ST_UNSUPPORTED);
        let ok = MediaFormat {
            mime: Some("video/x-vnd.on2.vp9"),
            width: 2,
            height: 2,
        };
        assert_eq!(movies.configure(1, Some(ok)).unwrap(), ST_OK);
        assert_eq!(movies.start(1), ST_OK);
        let (index, remaining) = movies.acquire_input(1).unwrap();
        assert_eq!((index, remaining), (0, 3));
        assert_eq!(movies.output_size(1).unwrap(), (6, 1));
        assert_eq!(movies.acquire_output(1), Err(ST_NO_OUTPUT));
        assert_eq!(movies.send_input(1, -1, 0, 0, 0, 0), ST_ERROR);
    }
}
