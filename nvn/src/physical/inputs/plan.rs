//! Static shape is retained by the exact input group. Every recorder still
//! admits its original live mapping incarnations and ordered logical effects.
use super::{
    super::{Origin, PhysicalUse},
    Effects,
};
use crate::{BufferAccess, Error, Recorder, allocation::Span, context::Context, map::Mapping};
use ash::vk::Handle;
use platform::fast_hash::FastHashSet;
use std::{ops::Range, sync::Arc};

pub(super) struct Effect {
    pub span: Span,
    pub write: bool,
    pub guest_span: u32,
}

pub(crate) struct Plan {
    context: Arc<Context>,
    mappings: Box<[Arc<Mapping>]>,
    uploads: Box<[Arc<crate::program::shader_data::Receipt>]>,
    pub(super) logical: Box<[BufferAccess]>,
    pub(super) effects: Box<[Effect]>,
    pub(super) guest_spans: Box<[Range<u64>]>,
    pub(super) guest_writes: bool,
    pub scope: Effects,
}

impl Plan {
    pub(super) fn new(rows: &[PhysicalUse]) -> Option<Self> {
        let context = rows.first()?.range.span.buffer.ctx.clone();
        let mut mappings: Vec<Arc<Mapping>> = Vec::new();
        let mut uploads: Vec<Arc<crate::program::shader_data::Receipt>> = Vec::new();
        let use_sets = rows.len() > 16;
        let mut seen_maps = if use_sets {
            Some(FastHashSet::with_capacity_and_hasher(
                rows.len(),
                Default::default(),
            ))
        } else {
            None
        };
        let mut seen_uploads = if use_sets {
            Some(FastHashSet::with_capacity_and_hasher(
                rows.len(),
                Default::default(),
            ))
        } else {
            None
        };
        let mut logical = crate::footprint::Footprint::default();
        let mut effects = Vec::with_capacity(rows.len());
        let mut guest_writes = false;
        let mut scope = Effects::default();
        for input in rows {
            let slice = &input.range;
            // Invalid static inputs retain the original row-by-row path so a
            // later static fault cannot overtake an earlier stale mapping.
            if !Arc::ptr_eq(&context, &slice.span.buffer.ctx) || input.write && !slice.writable {
                return None;
            }
            if let Origin::Prepared(upload) = &slice.origin {
                let fresh = match &mut seen_uploads {
                    Some(set) => set.insert(Arc::as_ptr(upload) as usize),
                    None => !uploads.iter().any(|existing| Arc::ptr_eq(existing, upload)),
                };
                if fresh {
                    uploads.push(upload.clone());
                }
            }
            if let [first, ..] = slice.origin.mappings() {
                for mapping in slice.origin.mappings() {
                    let fresh = match &mut seen_maps {
                        Some(set) => set.insert(Arc::as_ptr(mapping) as usize),
                        None => !mappings
                            .iter()
                            .any(|existing| Arc::ptr_eq(existing, mapping)),
                    };
                    if fresh {
                        mappings.push(mapping.clone());
                    }
                }
                let start = first.guest_at(slice.span.offset)?;
                let end = start.checked_add(slice.size())?;
                logical.use_operand(start, end, true, input.write, false);
            }
            let current = Effects::of(input);
            scope.join(current);
            if current.present {
                if slice.span.buffer.guest_origin.get().is_some() {
                    guest_writes |= input.write;
                }
                effects.push(Effect {
                    span: slice.span.clone(),
                    write: input.write,
                    guest_span: u32::MAX,
                });
            }
        }
        // The input group owns these immutable physical ranges. Coalesce at
        // that boundary once, so aliases, recording and tape entry all borrow
        // the same compact effects instead of revisiting overlapping rows.
        // Read and write roles stay separate, and no gap is filled.
        effects.sort_unstable_by_key(|effect| {
            (
                effect.span.buffer.handle.as_raw(),
                effect.write,
                effect.span.offset,
            )
        });
        effects.dedup_by(|next, previous| {
            if next.span.buffer.handle != previous.span.buffer.handle
                || next.write != previous.write
                || next.span.offset > previous.span.offset + previous.span.len
            {
                return false;
            }
            let end =
                (previous.span.offset + previous.span.len).max(next.span.offset + next.span.len);
            previous.span.len = end - previous.span.offset;
            true
        });
        // Build coalesced per-buffer guest spans (no cross-pool gap bridging)
        // and link each guest-backed effect to its compact envelope index.
        const SPAN_MERGE_GAP: u64 = 4096;
        let mut guest_rows: Vec<(u64, u64, u64, usize)> = effects
            .iter()
            .enumerate()
            .filter_map(|(idx, effect)| {
                effect.span.buffer.guest_origin.get()?;
                let start = effect.span.buffer.address + effect.span.offset;
                let end = start + effect.span.len;
                Some((effect.span.buffer.handle.as_raw(), start, end, idx))
            })
            .collect();
        guest_rows.sort_unstable_by_key(|&(handle, start, end, _)| (handle, start, end));
        let mut guest_spans: Vec<Range<u64>> = Vec::new();
        let mut cur_handle = 0u64;
        for (handle, start, end, idx) in guest_rows {
            if let Some(last) = guest_spans.last_mut()
                && handle == cur_handle
                && start <= last.end.saturating_add(SPAN_MERGE_GAP)
            {
                last.end = last.end.max(end);
                effects[idx].guest_span = (guest_spans.len() - 1) as u32;
            } else {
                cur_handle = handle;
                let span_idx = guest_spans.len() as u32;
                guest_spans.push(start..end);
                effects[idx].guest_span = span_idx;
            }
        }
        Some(Self {
            context,
            mappings: mappings.into_boxed_slice(),
            uploads: uploads.into_boxed_slice(),
            logical: logical.freeze_group(),
            effects: effects.into_boxed_slice(),
            guest_spans: guest_spans.into_boxed_slice(),
            guest_writes,
            scope,
        })
    }

    pub(crate) fn admit(&self, recorder: &mut Recorder<'_>) -> Result<(), Error> {
        if !Arc::ptr_eq(&self.context, recorder.ctx) {
            return Err(Error::WrongDevice);
        }
        for upload in &self.uploads {
            recorder.admit_upload(upload);
        }
        for mapping in &self.mappings {
            recorder.admit_mapping(mapping)?;
        }
        Ok(())
    }

    pub(super) fn reserved_bytes(rows: &[PhysicalUse]) -> usize {
        std::mem::size_of::<Self>()
            + rows.len()
                * (2 * std::mem::size_of::<BufferAccess>()
                    + std::mem::size_of::<Effect>()
                    + std::mem::size_of::<Range<u64>>()
                    + std::mem::size_of::<Arc<crate::program::shader_data::Receipt>>())
            + rows
                .iter()
                .map(|row| row.range.origin.mappings().len() * std::mem::size_of::<Arc<Mapping>>())
                .sum::<usize>()
    }
}

pub(super) fn effect(input: &PhysicalUse) -> bool {
    let slice = &input.range;
    slice.size() != 0 && !(slice.is_private_data() && !slice.writable && !input.write)
}
