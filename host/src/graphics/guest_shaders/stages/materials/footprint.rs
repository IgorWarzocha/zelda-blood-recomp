//! Full allocation inspection is bounded by time, not cache/request volume.
//! Every totals event still reports the current constant-time retention ledger.
use super::*;
use crate::graphics::guest_shaders::footprint::{Footprint, Reading};
use std::mem::{size_of, size_of_val};

impl Selections {
    pub(super) fn measure(&mut self) -> Reading {
        if !platform::frame_trace::event_enabled("nvn_material_retention") {
            return Reading::default();
        }
        let started = std::time::Instant::now();
        if let Some((at, reading)) = self.last_footprint {
            let elapsed = started.duration_since(at);
            if elapsed < std::time::Duration::from_secs(1) {
                return reading.aged(elapsed);
            }
        }
        let mut out = Footprint::default();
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
        let reading = out.reading(started.elapsed().as_nanos() as u64);
        self.last_footprint = Some((started, reading));
        reading
    }
}
