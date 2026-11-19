//! Packet-owned buffer geometry and original CPU capture membership.
use super::*;
use crate::native::{replay::Range, virtual_pool::Span};

const MAX_ROWS: usize = 4096;
const MAX_MEMBERS_PER_ROW: usize = 64;

#[derive(Default)]
pub(in crate::native) struct Declarations {
    mapping: u64,
    mapped: FastMap<(u64, u64), Span>,
    selectors: FastMap<(u64, u64, u64), Box<[usize]>>,
    layout: (u64, usize),
}

impl Declarations {
    pub(super) fn new(mapping: u64) -> Self {
        Self {
            mapping,
            ..Self::default()
        }
    }

    pub(super) fn record(
        &mut self,
        range: Range,
        resolve: impl FnOnce() -> Option<Span>,
    ) -> Option<Span> {
        let key = (range.address, range.size);
        if let Some(&span) = self.mapped.get(&key) {
            return Some(span);
        }
        if range.size == 0 || self.mapped.len() >= MAX_ROWS {
            return None;
        }
        let span = resolve()?;
        self.mapped.insert(key, span);
        Some(span)
    }

    pub(super) fn finish(&mut self, packet: &Packet) {
        self.layout = (packet.cpu_epoch, packet.ranges.len());
        for span in self.mapped.values() {
            let key = physical(*span);
            if self.selectors.contains_key(&key) {
                continue;
            }
            let mut indices = Vec::new();
            packet
                .index
                .visit_overlapping(span.serial, span.offset, span.size, &mut |i| {
                    if indices.len() <= MAX_MEMBERS_PER_ROW {
                        indices.push(i);
                    }
                });
            if indices.len() <= MAX_MEMBERS_PER_ROW {
                self.selectors.insert(key, indices.into_boxed_slice());
            }
        }
    }

    pub(in crate::native) fn span(&self, mapping: u64, range: Range) -> Option<Span> {
        if self.mapping != mapping {
            return None;
        }
        self.mapped.get(&(range.address, range.size)).copied()
    }

    pub(super) fn members(&self, packet: &Packet, mapping: u64, span: Span) -> Option<&[usize]> {
        // Acquire can replace/reorder; historical discovery can append.
        // Neither may use the original positive OR negative membership rows.
        if self.mapping != mapping || self.layout != (packet.cpu_epoch, packet.ranges.len()) {
            return None;
        }
        self.selectors.get(&physical(span)).map(Box::as_ref)
    }

    pub(super) fn retained_len(&self) -> usize {
        self.mapped.capacity() * std::mem::size_of::<((u64, u64), Span)>()
            + self.selectors.capacity() * std::mem::size_of::<((u64, u64, u64), Box<[usize]>)>()
            + self
                .selectors
                .values()
                .map(|row| std::mem::size_of_val(row.as_ref()))
                .sum::<usize>()
    }
}

pub(super) fn observe_members(rows: u64, count: u64) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    if rows == 0 {
        return;
    }
    static HITS: AtomicU64 = AtomicU64::new(0);
    static MEMBERS: AtomicU64 = AtomicU64::new(0);
    MEMBERS.fetch_add(count, Relaxed);
    let before = HITS.fetch_add(rows, Relaxed);
    let hits = before + rows;
    if before.leading_zeros() != hits.leading_zeros() {
        eprintln!(
            "nvn: packet input selector hits={hits} original_members={}; live writer mask and snapshot invalidations retained",
            MEMBERS.load(Relaxed),
        );
    }
}

fn physical(span: Span) -> (u64, u64, u64) {
    (span.serial, span.offset, span.size)
}
