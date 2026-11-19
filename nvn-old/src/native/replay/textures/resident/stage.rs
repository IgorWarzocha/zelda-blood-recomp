use super::*;
use crate::native::DeviceSession;
impl Executor {
    pub(in crate::native::replay::textures) fn stage_texture_residency(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        size: u64,
    ) -> Result<(), Error> {
        if self.memory.images[&serial].resident.is_some() {
            return Ok(());
        }
        let texture = self
            .texture_definition(runtime, serial)
            .ok_or(Error::Object(serial))?;
        let spans = texture.spans(runtime, size)?;
        let [span] = &spans[..] else {
            eager(1, "noncontiguous backing");
            return Ok(());
        };
        if self.audit.enabled() {
            eager(32, "ordered audit readbacks enabled");
            return Ok(());
        }
        let cpu_stamp = if span.cpu_address.is_some() {
            let stamp = self.memory.images[&serial]
                .source
                .as_ref()
                .and_then(|p| p.stamp.clone());
            if stamp.is_none() {
                eager(4, "native CPU source observation unavailable");
                return Ok(());
            }
            stamp
        } else {
            None
        };
        // A previously prepared overlapping texture makes ownership ambiguous
        // within a single draw/dispatch (before either writer is reported).
        for other in self.operation_textures.snapshot() {
            if other == serial
                || self.operation_textures.owner(other) == serial
                || !self.operation_textures.view_prepared(other)
            {
                continue;
            }
            let Some(other_texture) = runtime.shared.textures.get(&other) else {
                continue;
            };
            let other_layout = other_texture.layout;
            let Ok(other_spans) = other_texture.spans(runtime, other_layout.size) else {
                continue;
            };
            if other_spans.iter().any(|s| span_overlaps(s, span)) {
                if let [other_span] = &other_spans[..]
                    && !self.texture_texels_overlap(runtime, serial, *span, other, *other_span)?
                {
                    continue;
                }
                eager(16, "overlapping image ownership");
                return Ok(());
            }
        }
        self.memory.images.get_mut(&serial).unwrap().resident = Some(Resident {
            backing: *span,
            dirty: Vec::new(),
            pending_writes: Vec::new(),
            _dirty_lease: Default::default(),
            unsnapshotted: false,
            force_snapshot: false,
            prefix_snapshot: false,
            cpu_stamp,
            cpu_source_stamp: None,
            overwritten: Vec::new(),
        });
        self.track_exact_texture_resident(serial, *span);
        Ok(())
    }
}
