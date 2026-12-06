//! Static shape is retained by the exact input group. Every recorder still
//! admits its original live mapping incarnations and ordered logical effects.
use super::{
    super::{Origin, PhysicalSlice, PhysicalUse},
    Effects,
};
use crate::{BufferAccess, Error, Recorder, allocation::Span, context::Context, map::Mapping};
use ash::vk::Handle;
use platform::fast_hash::FastHashSet;
use std::{ops::Range, sync::Arc};

const SPAN_MERGE_GAP: u64 = 4096;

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
    /// Direct construction for already-sorted, non-overlapping read-only
    /// sub-slices of ONE `PhysicalSlice` — skips hashing, `Footprint`, sorting,
    /// dedup, and `guest_rows` allocation completely.
    pub(super) fn from_single_slice_reads(
        slice: &PhysicalSlice,
        rows: &[PhysicalUse],
    ) -> Option<Self> {
        let context = slice.span.buffer.ctx.clone();
        let uploads: Box<[_]> = match &slice.origin {
            Origin::Prepared(upload) => Box::new([upload.clone()]),
            _ => Box::new([]),
        };
        let slice_mappings = slice.origin.mappings();
        let mappings: Box<[_]> = if slice_mappings.len() <= 1 {
            slice_mappings.to_vec().into_boxed_slice()
        } else {
            let mut deduped: Vec<Arc<Mapping>> = Vec::with_capacity(slice_mappings.len());
            for mapping in slice_mappings {
                if !deduped
                    .iter()
                    .any(|existing| Arc::ptr_eq(existing, mapping))
                {
                    deduped.push(mapping.clone());
                }
            }
            deduped.into_boxed_slice()
        };
        let logical: Box<[BufferAccess]> = if let [first, ..] = slice_mappings {
            let mut accesses = Vec::<BufferAccess>::with_capacity(rows.len());
            for row in rows {
                let start = first.guest_at(row.range.span.offset)?;
                let len = row.range.size();
                let _end = start.checked_add(len)?;
                if let Some(last) = accesses.last_mut()
                    && start <= last.address + last.size
                {
                    let end = (last.address + last.size).max(start + len);
                    last.size = end - last.address;
                } else {
                    accesses.push(BufferAccess {
                        address: start,
                        size: len,
                        read: true,
                        write: false,
                    });
                }
            }
            accesses.into_boxed_slice()
        } else {
            Box::new([])
        };

        let present = !(slice.is_private_data() && !slice.writable);
        let scope = Effects {
            shader_writes: false,
            present,
            write: false,
            conditional_write: false,
        };
        if !present {
            return Some(Self {
                context,
                mappings,
                uploads,
                logical,
                effects: Box::new([]),
                guest_spans: Box::new([]),
                guest_writes: false,
                scope,
            });
        }

        let mut effects = Vec::<Effect>::with_capacity(rows.len());
        for row in rows {
            let span = &row.range.span;
            if let Some(last) = effects.last_mut()
                && span.offset <= last.span.offset + last.span.len
            {
                let end = (last.span.offset + last.span.len).max(span.offset + span.len);
                last.span.len = end - last.span.offset;
            } else {
                effects.push(Effect {
                    span: span.clone(),
                    write: false,
                    guest_span: u32::MAX,
                });
            }
        }

        let guest_spans: Box<[Range<u64>]> = if slice.span.buffer.guest_origin.get().is_some() {
            let base = slice.span.buffer.address;
            let mut spans = Vec::<Range<u64>>::with_capacity(1);
            for effect in &mut effects {
                let start = base + effect.span.offset;
                let end = start + effect.span.len;
                if let Some(last) = spans.last_mut()
                    && start <= last.end.saturating_add(SPAN_MERGE_GAP)
                {
                    last.end = last.end.max(end);
                    effect.guest_span = (spans.len() - 1) as u32;
                } else {
                    let span_idx = spans.len() as u32;
                    spans.push(start..end);
                    effect.guest_span = span_idx;
                }
            }
            spans.into_boxed_slice()
        } else {
            Box::new([])
        };

        Some(Self {
            context,
            mappings,
            uploads,
            logical,
            effects: effects.into_boxed_slice(),
            guest_spans,
            guest_writes: false,
            scope,
        })
    }

    pub(super) fn new(rows: &[PhysicalUse]) -> Option<Self> {
        let context = rows.first()?.range.span.buffer.ctx.clone();
        let mut mappings: Vec<Arc<Mapping>> = Vec::with_capacity(rows.len().min(8));
        let mut uploads: Vec<Arc<crate::program::shader_data::Receipt>> =
            Vec::with_capacity(rows.len().min(8));
        let mut seen_maps: Option<FastHashSet<usize>> = None;
        let mut seen_uploads: Option<FastHashSet<usize>> = None;
        let mut last_mapping: *const Mapping = std::ptr::null();
        let mut last_upload: *const crate::program::shader_data::Receipt = std::ptr::null();
        let mut logical_reads: Vec<(u64, u64)> = Vec::with_capacity(rows.len());
        let mut logical_writes: Vec<(u64, u64)> = Vec::new();
        let mut reads_compact = 0usize;
        let mut writes_compact = 0usize;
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
                let ptr = Arc::as_ptr(upload);
                if ptr != last_upload {
                    last_upload = ptr;
                    let fresh = match &mut seen_uploads {
                        Some(set) => set.insert(ptr as usize),
                        None => {
                            if uploads.iter().any(|existing| Arc::as_ptr(existing) == ptr) {
                                false
                            } else {
                                if uploads.len() == 16 {
                                    let mut set = FastHashSet::with_capacity_and_hasher(
                                        32,
                                        Default::default(),
                                    );
                                    for existing in &uploads {
                                        set.insert(Arc::as_ptr(existing) as usize);
                                    }
                                    set.insert(ptr as usize);
                                    seen_uploads = Some(set);
                                }
                                true
                            }
                        }
                    };
                    if fresh {
                        uploads.push(upload.clone());
                    }
                }
            }
            if let [first, ..] = slice.origin.mappings() {
                for mapping in slice.origin.mappings() {
                    let ptr = Arc::as_ptr(mapping);
                    if ptr == last_mapping {
                        continue;
                    }
                    last_mapping = ptr;
                    let fresh = match &mut seen_maps {
                        Some(set) => set.insert(ptr as usize),
                        None => {
                            if mappings.iter().any(|existing| Arc::as_ptr(existing) == ptr) {
                                false
                            } else {
                                if mappings.len() == 16 {
                                    let mut set = FastHashSet::with_capacity_and_hasher(
                                        32,
                                        Default::default(),
                                    );
                                    for existing in &mappings {
                                        set.insert(Arc::as_ptr(existing) as usize);
                                    }
                                    set.insert(ptr as usize);
                                    seen_maps = Some(set);
                                }
                                true
                            }
                        }
                    };
                    if fresh {
                        mappings.push(mapping.clone());
                    }
                }
                let start = first.guest_at(slice.span.offset)?;
                let end = start.checked_add(slice.size())?;
                // `full_overwrite` is always false here, so bypass `Footprint::overwritten.gaps`.
                crate::footprint::push_range(&mut logical_reads, &mut reads_compact, start, end);
                if input.write {
                    crate::footprint::push_range(
                        &mut logical_writes,
                        &mut writes_compact,
                        start,
                        end,
                    );
                }
            }
            let current = Effects::of(input);
            scope.join(current);
            if current.present {
                if effects.is_empty() {
                    effects.reserve(rows.len());
                }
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
        if effects.len() > 1 {
            let effect_key = |effect: &Effect| {
                (
                    effect.span.buffer.handle.as_raw(),
                    effect.write,
                    effect.span.offset,
                )
            };
            if effects
                .windows(2)
                .any(|w| effect_key(&w[0]) > effect_key(&w[1]))
            {
                effects.sort_unstable_by_key(effect_key);
            }
            effects.dedup_by(|next, previous| {
                if next.span.buffer.handle != previous.span.buffer.handle
                    || next.write != previous.write
                    || next.span.offset > previous.span.offset + previous.span.len
                {
                    return false;
                }
                let end = (previous.span.offset + previous.span.len)
                    .max(next.span.offset + next.span.len);
                previous.span.len = end - previous.span.offset;
                true
            });
        }
        // Build coalesced per-buffer guest spans (no cross-pool gap bridging)
        // and link each guest-backed effect to its compact envelope index.
        let mut guest_spans: Vec<Range<u64>> = Vec::new();
        if !effects.is_empty() {
            if !scope.write {
                // All effects have `write == false`, so `effects` is already sorted
                // by `(handle, offset)` — build `guest_spans` in a single pass with
                // zero intermediate `guest_rows` allocation or sort.
                let mut cur_handle = 0u64;
                for effect in &mut effects {
                    if effect.span.buffer.guest_origin.get().is_none() {
                        continue;
                    }
                    let handle = effect.span.buffer.handle.as_raw();
                    let start = effect.span.buffer.address + effect.span.offset;
                    let end = start + effect.span.len;
                    if let Some(last) = guest_spans.last_mut()
                        && handle == cur_handle
                        && start <= last.end.saturating_add(SPAN_MERGE_GAP)
                    {
                        last.end = last.end.max(end);
                        effect.guest_span = (guest_spans.len() - 1) as u32;
                    } else {
                        cur_handle = handle;
                        let span_idx = guest_spans.len() as u32;
                        guest_spans.push(start..end);
                        effect.guest_span = span_idx;
                    }
                }
            } else {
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
                if guest_rows.len() > 1
                    && guest_rows
                        .windows(2)
                        .any(|w| (w[0].0, w[0].1, w[0].2) > (w[1].0, w[1].1, w[1].2))
                {
                    guest_rows
                        .sort_unstable_by_key(|&(handle, start, end, _)| (handle, start, end));
                }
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
            }
        }
        let logical = if logical_reads.is_empty() && logical_writes.is_empty() {
            Box::new([])
        } else {
            crate::footprint::freeze_ranges(logical_reads, logical_writes)
        };
        Some(Self {
            context,
            mappings: mappings.into_boxed_slice(),
            uploads: uploads.into_boxed_slice(),
            logical,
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
