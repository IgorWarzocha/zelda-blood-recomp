//! Sample only on the existing trace cadence, without retaining any product.
use super::*;
use crate::graphics::guest_shaders::footprint::Footprint;
use std::mem::{size_of, size_of_val};

impl Selections {
    pub(super) fn measure(&mut self) -> Footprint {
        let mut out = Footprint::default();
        if !platform::frame_trace::event_enabled("nvn_stage_preparation") {
            return out;
        }
        let started = std::time::Instant::now();
        // HashMap exposes usable element capacity, not allocated bucket bytes.
        out.opaque += self.entries.capacity() * size_of::<(Arc<Key>, Entry)>();
        out.private += self.order.capacity() * size_of::<Arc<Key>>();
        for (key, entry) in &mut self.entries {
            out.private += size_of::<Key>()
                + 2 * size_of::<usize>()
                + key.words.capacity() * size_of::<Option<u32>>();
            entry.charge.measure(&mut out);
            out.private += entry.material.retained_metadata_bytes();
            entry.material.inspect_retained(|selected| {
                out.private(
                    selected.witnesses.as_ptr() as usize,
                    size_of_val(selected.witnesses.as_ref()) + 2 * size_of::<usize>(),
                );
                selected.material.measure(&mut out);
            });
        }
        out.sample_ns = started.elapsed().as_nanos() as u64;
        out
    }
}
