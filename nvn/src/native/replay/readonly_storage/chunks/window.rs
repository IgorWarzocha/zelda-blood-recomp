//! One admitted capture retains aligned chunk IDs, never its payload or authority.
use super::CHUNK;
use std::{
    borrow::Cow,
    sync::{Arc, Weak},
};

#[derive(Default)]
pub(super) struct Window {
    capture: Weak<Vec<u8>>,
    first: usize,
    buffers: Vec<u64>,
    generation: u64,
}

impl Window {
    pub(super) fn covers(
        &self,
        capture: &Arc<Vec<u8>>,
        first: usize,
        last: usize,
        generation: u64,
    ) -> bool {
        self.capture.as_ptr() == Arc::as_ptr(capture)
            && self.generation == generation
            && first >= self.first
            && last <= self.first + self.buffers.len()
    }

    pub(super) fn take(&mut self) -> Vec<u64> {
        self.capture = Weak::new();
        let mut buffers = std::mem::take(&mut self.buffers);
        buffers.clear();
        buffers
    }

    pub(super) fn remember(
        &mut self,
        capture: &Arc<Vec<u8>>,
        first: usize,
        generation: u64,
        buffers: Vec<u64>,
    ) {
        self.capture = Arc::downgrade(capture);
        self.first = first;
        self.generation = generation;
        self.buffers = buffers;
    }

    pub(super) fn copies(&self, offset: usize, end: usize) -> Copies<'_> {
        let first = offset / CHUNK;
        let buffers = &self.buffers[first - self.first..end.div_ceil(CHUNK) - self.first];
        Copies::new(Cow::Borrowed(buffers), first, offset, end)
    }
}

/// Exact source intervals, regardless of the containing aligned chunk size.
pub(in crate::native::replay) struct Copies<'a> {
    buffers: Cow<'a, [u64]>,
    first: usize,
    offset: usize,
    end: usize,
    index: usize,
}

impl<'a> Copies<'a> {
    fn new(buffers: Cow<'a, [u64]>, first: usize, offset: usize, end: usize) -> Self {
        Self {
            buffers,
            first,
            offset,
            end,
            index: 0,
        }
    }

    pub(super) fn empty() -> Self {
        Self::new(Cow::Borrowed(&[]), 0, 0, 0)
    }

    pub(super) fn owned(buffers: Vec<u64>, first: usize, offset: usize, end: usize) -> Self {
        Self::new(Cow::Owned(buffers), first, offset, end)
    }
}

impl Iterator for Copies<'_> {
    type Item = (u64, u64, u64, u64);

    fn next(&mut self) -> Option<Self::Item> {
        let buffer = *self.buffers.get(self.index)?;
        let start = (self.first + self.index) * CHUNK;
        self.index += 1;
        let lo = start.max(self.offset);
        let hi = start.saturating_add(CHUNK).min(self.end);
        Some((
            (lo - self.offset) as u64,
            buffer,
            (lo - start) as u64,
            (hi - lo) as u64,
        ))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let left = self.buffers.len() - self.index;
        (left, Some(left))
    }
}

impl ExactSizeIterator for Copies<'_> {}
