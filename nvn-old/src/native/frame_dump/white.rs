//! Bounded selection by actual guest-source pixels, never desktop/HUD colour.
use super::*;
use std::fs::File;

const CANDIDATES: u64 = 4096;
const WINDOW_MS: u128 = 120_000;
const PIXEL_BYTES: u64 = 64 * 1024 * 1024;

pub(in crate::native) struct Search {
    file: File,
    first: Option<Instant>,
    candidates: u64,
    bytes: u64,
    closed: bool,
    matched: bool,
    sample_white: u64,
    full_white: u64,
    full_pixels: u64,
}

impl Search {
    pub(super) fn open(path: &std::path::Path) -> Result<Self, Error> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| Error::FrameDump(e.to_string()))?;
        }
        let mut name = path.as_os_str().to_os_string();
        name.push(".match.jsonl");
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(PathBuf::from(name))
            .map_err(|e| Error::FrameDump(e.to_string()))?;
        let mut search = Self {
            file,
            first: None,
            candidates: 0,
            bytes: 0,
            closed: false,
            matched: false,
            sample_white: 0,
            full_white: 0,
            full_pixels: 0,
        };
        search.record("armed", 0)?;
        eprintln!(
            "nvn: frame MATCH=white uses actual crop 8x8 samples (all RGB>=240), then full crop >=95% RGB>=240; limits candidates={CANDIDATES} search_ms={WINDOW_MS} total_pixel_bytes={PIXEL_BYTES}; explicit diagnostic physical waits, not timing acceptance"
        );
        Ok(search)
    }

    pub(in crate::native) fn pending(&self) -> bool {
        !self.closed
    }

    pub(in crate::native) fn begin(&mut self, ordinal: u64) -> Result<bool, Error> {
        if self.closed {
            return Ok(false);
        }
        let first = self.first.get_or_insert_with(Instant::now);
        if first.elapsed().as_millis() >= WINDOW_MS {
            self.close("nonmatch_time_budget", ordinal)?;
            return Ok(false);
        }
        if self.candidates >= CANDIDATES || self.bytes + 256 > PIXEL_BYTES {
            self.close("nonmatch_candidate_or_byte_budget", ordinal)?;
            return Ok(false);
        }
        self.candidates += 1;
        self.bytes += 256;
        if self.candidates.is_power_of_two() {
            self.record("probing", ordinal)?;
        }
        Ok(true)
    }

    pub(in crate::native) fn sample_matches(
        &mut self,
        pixels: &[u8],
        ordinal: u64,
    ) -> Result<bool, Error> {
        if pixels.len() != 256 {
            return Err(Error::Argument);
        }
        self.sample_white = pixels
            .chunks_exact(4)
            .filter(|p| p[..3].iter().all(|&v| v >= 240))
            .count() as u64;
        let matches = self.sample_white == 64;
        if self.candidates.is_power_of_two() {
            self.record("sampled", ordinal)?;
        }
        if !matches
            && self
                .first
                .is_some_and(|at| at.elapsed().as_millis() >= WINDOW_MS)
        {
            self.close("nonmatch_time_budget", ordinal)?;
        }
        Ok(matches)
    }

    pub(in crate::native) fn admit_full(
        &mut self,
        dimensions: [u32; 2],
        ordinal: u64,
    ) -> Result<bool, Error> {
        if self
            .first
            .is_some_and(|at| at.elapsed().as_millis() >= WINDOW_MS)
        {
            self.close("nonmatch_time_budget", ordinal)?;
            return Ok(false);
        }
        let bytes = u64::from(dimensions[0])
            .checked_mul(u64::from(dimensions[1]))
            .and_then(|n| n.checked_mul(4))
            .ok_or(Error::Argument)?;
        if self
            .bytes
            .checked_add(bytes)
            .is_none_or(|n| n > PIXEL_BYTES)
        {
            self.close("nonmatch_full_readback_byte_budget", ordinal)?;
            return Ok(false);
        }
        self.bytes += bytes;
        Ok(true)
    }

    pub(in crate::native) fn full_matches(
        &mut self,
        image: &vk::graphics::RgbaImage,
        crop: [i32; 4],
        ordinal: u64,
    ) -> Result<bool, Error> {
        let [x, y, w, h] = crop.map(|v| usize::try_from(v).map_err(|_| Error::Argument));
        let (x, y, w, h) = (x?, y?, w?, h?);
        let width = image.width as usize;
        if w == 0
            || h == 0
            || x.checked_add(w).is_none_or(|n| n > width)
            || y.checked_add(h).is_none_or(|n| n > image.height as usize)
            || image.bytes.len() != width * image.height as usize * 4
        {
            return Err(Error::Argument);
        }
        let mut white = 0u64;
        for row in y..y + h {
            for pixel in
                image.bytes[(row * width + x) * 4..(row * width + x + w) * 4].chunks_exact(4)
            {
                white += u64::from(pixel[..3].iter().all(|&v| v >= 240));
            }
        }
        self.full_white = white;
        self.full_pixels = w as u64 * h as u64;
        self.matched = white * 100 >= self.full_pixels * 95;
        self.record(
            if self.matched {
                "matched_pixels_pending_save"
            } else {
                "nonmatch_full_crop"
            },
            ordinal,
        )?;
        Ok(self.matched)
    }

    pub(super) fn saved(&mut self, ordinal: u64) -> Result<(), Error> {
        self.close("saved_matching_source", ordinal)
    }

    fn close(&mut self, status: &str, ordinal: u64) -> Result<(), Error> {
        self.record(status, ordinal)?;
        self.closed = true;
        eprintln!(
            "nvn: frame MATCH=white status={status} candidates={} total_pixel_bytes={} source_ordinal={ordinal}; ancestry readbacks are separately bounded by INPUTS",
            self.candidates, self.bytes
        );
        Ok(())
    }

    fn record(&mut self, status: &str, ordinal: u64) -> Result<(), Error> {
        writeln!(self.file,"{{\"status\":\"{status}\",\"source_ordinal\":{ordinal},\"candidates\":{},\"pixel_bytes\":{},\"candidate_limit\":{CANDIDATES},\"window_limit_ms\":{WINDOW_MS},\"pixel_byte_limit\":{PIXEL_BYTES},\"sample_points\":64,\"sample_white_pixels\":{},\"full_white_pixels\":{},\"full_pixels\":{},\"minimum_rgb\":240,\"full_crop_white_percent\":95,\"search_elapsed_ms\":{}}}",self.candidates,self.bytes,self.sample_white,self.full_white,self.full_pixels,self.first.map_or(0,|at|at.elapsed().as_millis())).map_err(|e| Error::FrameDump(e.to_string()))
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        if !self.closed {
            let status = if self.matched {
                "incomplete_matching_source_not_saved"
            } else {
                "incomplete_no_matching_resolved_source"
            };
            if let Err(error) = self.record(status, 0) {
                eprintln!("nvn: MATCH=white final status write failed: {error:?}");
            }
        }
    }
}
