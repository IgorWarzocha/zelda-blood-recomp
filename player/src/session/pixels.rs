//! Immutable UI pictures shared across guest and independent host presents.
use std::sync::Arc;

const MAX_RETAINED: usize = 8;
const MAX_RETAINED_BYTES: usize = 64 * 1024 * 1024;

pub(super) struct Pixels {
    current: Arc<Vec<u8>>,
    retained: Vec<Arc<Vec<u8>>>,
}

impl Pixels {
    pub(super) fn new(bytes: usize) -> Self {
        Self {
            current: Arc::new(vec![0; bytes]),
            retained: Vec::new(),
        }
    }

    pub(super) fn prepare(&mut self, bytes: usize) {
        self.retained.retain(|pixels| pixels.len() == bytes);
        if Arc::get_mut(&mut self.current).is_none() {
            let reusable = self
                .retained
                .iter_mut()
                .position(|pixels| pixels.len() == bytes && Arc::get_mut(pixels).is_some());
            let next = match reusable {
                Some(index) => self.retained.swap_remove(index),
                None => Arc::new(Vec::new()),
            };
            let previous = std::mem::replace(&mut self.current, next);
            // Retaining a shared picture never grants mutation. Reuse it only
            // after every presenter and GPU-slot version witness has let go.
            let retained_bytes: usize = self.retained.iter().map(|pixels| pixels.capacity()).sum();
            if previous.len() == bytes
                && self.retained.len() < MAX_RETAINED
                && previous.capacity() <= MAX_RETAINED_BYTES.saturating_sub(retained_bytes)
            {
                self.retained.push(previous);
            }
        }
        // The painter clears and redraws every pixel, so copy-on-write would
        // copy an obsolete full-window picture for no useful input.
        let pixels = Arc::get_mut(&mut self.current).expect("private overlay paint buffer");
        pixels.resize(bytes, 0);
    }

    pub(super) fn paint(&mut self) -> &mut [u8] {
        Arc::get_mut(&mut self.current).expect("private overlay paint buffer")
    }

    pub(super) fn snapshot(&self) -> Arc<Vec<u8>> {
        self.current.clone()
    }
}
