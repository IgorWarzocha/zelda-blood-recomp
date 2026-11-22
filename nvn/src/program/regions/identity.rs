//! Exact dynamic effects qualify the static native primary without retaining
//! current guest resources in the idle executable cache.
use super::Region;
use crate::{allocation::Buffer, execute::GeneratedIdentity, hazards::Scope, surface::WeakSurface};
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};

type BufferKey = (usize, u64, u64);

pub(super) struct Identity {
    fixed: GeneratedIdentity,
    gate: Option<(Weak<Buffer>, u64, u64)>,
    buffers: HashMap<BufferKey, (Weak<Buffer>, Scope)>,
    images: HashMap<usize, (WeakSurface, [u64; 3])>,
}

fn image_values(use_: &crate::execute::ImageUse) -> [u64; 3] {
    [
        use_.stages.as_raw(),
        use_.access.as_raw(),
        u64::from(use_.shader_read)
            | u64::from(use_.attachment_only) << 1
            | u64::from(use_.guest_write) << 2,
    ]
}

impl Identity {
    pub fn capture(region: &Region<'_>) -> Option<Self> {
        let fixed = region.launches[0].generated_identity()?;
        let buffers = region
            .buffers
            .iter()
            .map(|use_| {
                (
                    (
                        Arc::as_ptr(&use_.span.buffer) as usize,
                        use_.span.offset,
                        use_.span.len,
                    ),
                    (Arc::downgrade(&use_.span.buffer), use_.scope),
                )
            })
            .collect();
        let images = region
            .images
            .iter()
            .map(|use_| {
                (
                    Arc::as_ptr(&use_.surface.0) as usize,
                    (use_.surface.downgrade(), image_values(use_)),
                )
            })
            .collect();
        Some(Self {
            fixed,
            gate: region.gate.map(|gate| {
                let span = &gate.read().span;
                (Arc::downgrade(&span.buffer), span.offset, span.len)
            }),
            buffers,
            images,
        })
    }

    pub fn matches(&self, region: &Region<'_>) -> bool {
        self.matches_inputs(
            region.launches[0],
            region.gate,
            &region.buffers,
            &region.images,
        )
    }

    pub fn matches_inputs(
        &self,
        first: &crate::execute::Launch,
        gate: Option<&crate::predicate::Gate>,
        buffers: &[crate::hazards::Use],
        images: &[crate::execute::ImageUse],
    ) -> bool {
        let same_gate = match (&self.gate, gate) {
            (None, None) => true,
            (Some((owner, offset, len)), Some(gate)) => {
                let span = &gate.read().span;
                owner.as_ptr() == Arc::as_ptr(&span.buffer)
                    && *offset == span.offset
                    && *len == span.len
            }
            _ => false,
        };
        same_gate
            && self.fixed.matches(first)
            && self.buffers.len() == buffers.len()
            && self.images.len() == images.len()
            && buffers.iter().all(|use_| {
                self.buffers
                    .get(&(
                        Arc::as_ptr(&use_.span.buffer) as usize,
                        use_.span.offset,
                        use_.span.len,
                    ))
                    .is_some_and(|(owner, scope)| {
                        owner.as_ptr() == Arc::as_ptr(&use_.span.buffer) && *scope == use_.scope
                    })
            })
            && images.iter().all(|use_| {
                self.images
                    .get(&(Arc::as_ptr(&use_.surface.0) as usize))
                    .is_some_and(|(owner, values)| {
                        owner.matches(&use_.surface) && *values == image_values(use_)
                    })
            })
    }

    pub fn estimate(&self) -> u64 {
        // Driver command storage is opaque. This is a cache admission charge,
        // not a measurement of device allocation or transferred bytes.
        16384 + (self.buffers.len() + self.images.len()) as u64 * 128
    }
}
