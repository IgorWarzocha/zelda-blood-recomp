//! Bounded present ring and the thumbnails that stay with those presents.

use std::collections::VecDeque;

use super::sample::{RingCapacity, Sample, THUMB_RGBA_BYTES};
use crate::{Error, PresentFrame};

struct Thumbnail {
    frame: PresentFrame,
    rgba: Box<[u8]>,
}

pub struct Ring {
    capacity: RingCapacity,
    samples: VecDeque<Sample>,
    recorded: u64,
    thumbs: Vec<Thumbnail>,
}

impl Ring {
    pub fn new(capacity: RingCapacity) -> Self {
        Self {
            capacity,
            samples: VecDeque::with_capacity(capacity.get() as usize),
            recorded: 0,
            thumbs: Vec::new(),
        }
    }

    pub const fn capacity(&self) -> RingCapacity {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub const fn recorded(&self) -> u64 {
        self.recorded
    }

    pub fn thumbnail_count(&self) -> usize {
        self.thumbs.len()
    }

    pub fn get(&self, oldest_index: usize) -> Option<&Sample> {
        self.samples.get(oldest_index)
    }

    pub fn iter(&self) -> std::collections::vec_deque::Iter<'_, Sample> {
        self.samples.iter()
    }

    pub fn copy_samples(&self) -> Vec<Sample> {
        self.samples.iter().copied().collect()
    }

    pub fn push(&mut self, sample: Sample) {
        if self.samples.len() == self.capacity.get() as usize {
            if let Some(old) = self.samples.pop_front() {
                self.drop_thumb(old.frame);
            }
        }
        self.samples.push_back(sample);
        self.recorded = self.recorded.saturating_add(1);
    }

    /// Copies `rgba` for a present still in the ring. A later store replaces it.
    pub fn store_thumbnail(&mut self, frame: PresentFrame, rgba: &[u8]) -> Result<(), Error> {
        if rgba.len() != THUMB_RGBA_BYTES {
            return Err(Error::ThumbnailSize);
        }
        if !self.samples.iter().any(|sample| sample.frame == frame) {
            return Err(Error::ThumbnailMissing);
        }
        if let Some(slot) = self.thumbs.iter_mut().find(|slot| slot.frame == frame) {
            slot.rgba.copy_from_slice(rgba);
            return Ok(());
        }
        let mut stored = vec![0_u8; THUMB_RGBA_BYTES].into_boxed_slice();
        stored.copy_from_slice(rgba);
        self.thumbs.push(Thumbnail {
            frame,
            rgba: stored,
        });
        Ok(())
    }

    pub fn read_thumbnail(&self, frame: PresentFrame, rgba: &mut [u8]) -> Result<(), Error> {
        if rgba.len() != THUMB_RGBA_BYTES {
            return Err(Error::ThumbnailSize);
        }
        let Some(slot) = self.thumbs.iter().find(|slot| slot.frame == frame) else {
            return Err(Error::ThumbnailMissing);
        };
        rgba.copy_from_slice(&slot.rgba);
        Ok(())
    }

    fn drop_thumb(&mut self, frame: PresentFrame) {
        if self.samples.iter().any(|sample| sample.frame == frame) {
            return;
        }
        self.thumbs.retain(|slot| slot.frame != frame);
    }
}
