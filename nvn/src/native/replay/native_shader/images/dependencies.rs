//! Descriptor definition reuse is not counter visibility or a null-byte proof.
use super::*;
use crate::native::virtual_pool::Span;

#[derive(Default)]
pub(super) struct Dependencies {
    pub(super) spans: Vec<Span>,
    null_slot: Option<(u64, bool)>,
}

impl Dependencies {
    pub(super) fn descriptor(
        &mut self,
        runtime: &Runtime,
        pool: DescriptorPoolRef,
        id: u32,
    ) -> Result<Option<Value>, Error> {
        let (key, span) = runtime.descriptor_slot(pool, id)?;
        self.spans.push(span);
        Ok(runtime
            .descriptors
            .get(&key)
            .map(|registration| registration.value))
    }

    pub(super) fn null_empty(&mut self, runtime: &Runtime, address: u64) -> Result<bool, Error> {
        let empty = runtime.gpu_read(address, 32)?.iter().all(|&byte| byte == 0);
        self.null_slot = Some((address, empty));
        Ok(empty)
    }

    pub(super) fn validate(&self, runtime: &Runtime) -> Result<bool, Error> {
        runtime.counter_span_dependency(&self.spans)?;
        if let Some((address, empty)) = self.null_slot {
            // Both admission AND omission depend on this result. A formerly
            // nonzero unregistered slot can become a legal null without any
            // registration call or mapping change.
            if runtime.gpu_read(address, 32)?.iter().all(|&byte| byte == 0) != empty {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(super) fn normalize(&mut self) {
        let cpu_base = |s: &Span| s.cpu_address.map(|a| i128::from(a) - i128::from(s.offset));
        self.spans
            .sort_unstable_by_key(|s| (s.serial, s.pool, s.storage_size, cpu_base(s), s.offset));
        let mut merged: Vec<Span> = Vec::new();
        for span in self.spans.drain(..) {
            if let Some(last) = merged.last_mut()
                && (last.serial, last.pool, last.storage_size, cpu_base(last))
                    == (span.serial, span.pool, span.storage_size, cpu_base(&span))
                && span.offset <= last.offset.saturating_add(last.size)
            {
                last.size = last
                    .size
                    .max(span.offset.saturating_add(span.size) - last.offset);
                continue;
            }
            merged.push(span);
        }
        self.spans = merged;
    }
}
