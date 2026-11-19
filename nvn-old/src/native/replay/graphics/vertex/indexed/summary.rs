//! Immutable byte facts only; every use still admits current index authority.
use super::*;
use crate::native::{asynchronous::CapturedInputPart, fast_map::FastMap};
use std::collections::VecDeque;
use std::sync::{Arc, Weak};

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct Key {
    source: usize,
    offset: usize,
    size: usize,
    stride: u64,
    restart: Option<u32>,
}

struct Entry {
    source: Weak<Vec<u8>>,
    bounds: (u32, u32),
}

#[derive(Default)]
pub(in crate::native::replay) struct IndexBounds {
    entries: FastMap<Key, Entry>,
    order: VecDeque<Key>,
    hits: u64,
    decoded_bytes: u64,
    draws: u64,
    streams: u64,
    declared_bytes: u64,
    prepared_bytes: u64,
    probe_mapping_hits: u64,
}

impl IndexBounds {
    pub(super) fn used_probe_mapping(&mut self, reused: bool) {
        self.probe_mapping_hits += u64::from(reused);
    }

    pub(super) fn get(
        &mut self,
        part: &CapturedInputPart,
        stride: u64,
        restart: Option<u32>,
    ) -> Option<(u32, u32)> {
        let size = usize::try_from(part.output.end.checked_sub(part.output.start)?).ok()?;
        let key = Key {
            source: Arc::as_ptr(&part.bytes) as usize,
            offset: part.offset,
            size,
            stride,
            restart,
        };
        if let Some(entry) = self.entries.get(&key)
            && let Some(source) = entry.source.upgrade()
            && Arc::ptr_eq(&source, &part.bytes)
        {
            self.hits += 1;
            return Some(entry.bounds);
        }
        let bytes = part
            .bytes
            .get(part.offset..part.offset.checked_add(size)?)?;
        let stride = usize::try_from(stride).ok()?;
        if bytes.is_empty() || !matches!(stride, 1 | 2 | 4) || bytes.len() % stride != 0 {
            return None;
        }
        let mut bounds = (u32::MAX, 0);
        for bytes in bytes.chunks_exact(stride) {
            let index = match bytes {
                [a] => u32::from(*a),
                [a, b] => u32::from(u16::from_le_bytes([*a, *b])),
                [a, b, c, d] => u32::from_le_bytes([*a, *b, *c, *d]),
                _ => return None,
            };
            if Some(index) != restart {
                bounds.0 = bounds.0.min(index);
                bounds.1 = bounds.1.max(index);
            }
        }
        // All-restart draws have no vertex fetch; element zero is a harmless
        // conservative extent that keeps the renderer's nonempty bindings.
        if bounds.0 > bounds.1 {
            bounds = (0, 0);
        }
        self.decoded_bytes += size as u64;
        if !self.entries.contains_key(&key) {
            const LIMIT: usize = 4096;
            if self.order.len() == LIMIT
                && let Some(oldest) = self.order.pop_front()
            {
                self.entries.remove(&oldest);
            }
            self.order.push_back(key);
        }
        self.entries.insert(
            key,
            Entry {
                source: Arc::downgrade(&part.bytes),
                bounds,
            },
        );
        Some(bounds)
    }

    pub(super) fn prepared(&mut self, state: &Snapshot, ranges: &[Option<u64>; 16]) {
        self.draws += 1;
        for (stream, size) in ranges.iter().enumerate() {
            if let Some(size) = size {
                self.streams += 1;
                self.declared_bytes += state.vertices[stream].size;
                self.prepared_bytes += size;
            }
        }
        if self.draws.is_power_of_two() {
            eprintln!(
                "nvn: bounded indexed inputs draws={} streams={} declared_bytes={} prepared_bytes={} index_summary_hits={} decoded_index_bytes={} probe_mapping_hits={}; exact immutable index source bound, current vertex authority retained, no GPU readback",
                self.draws,
                self.streams,
                self.declared_bytes,
                self.prepared_bytes,
                self.hits,
                self.decoded_bytes,
                self.probe_mapping_hits,
            );
        }
    }
}
