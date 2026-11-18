//! Metadata only: bounded producer history and exact queued-coverage facts.
use super::*;
use crate::native::{provenance as p, virtual_pool::Span};
use std::sync::Arc;

fn overlap(a: u64, n: u64, b: u64, m: u64) -> u64 {
    a.saturating_add(n)
        .min(b.saturating_add(m))
        .saturating_sub(a.max(b))
}

// Diagnostic consumers retain four entries, but must count all omitted facts.
// Keep the lowest original capture indices while walking the interval index;
// traversal order is never exposed as capture order.
#[derive(Default)]
struct Prefix {
    indices: [usize; 4],
    len: usize,
    total: usize,
}

impl Prefix {
    fn retain(&mut self, index: usize) {
        self.total += 1;
        let at = self.indices[..self.len].partition_point(|&old| old < index);
        if at == self.indices.len() {
            return;
        }
        let end = self.len.min(self.indices.len() - 1);
        self.indices.copy_within(at..end, at + 1);
        self.indices[at] = index;
        self.len = (self.len + 1).min(self.indices.len());
    }

    fn indices(&self) -> &[usize] {
        &self.indices[..self.len]
    }
}

fn selected(packet: &Packet, span: Span) -> (Prefix, Prefix) {
    let mut captures = Prefix::default();
    let mut invalidations = Prefix::default();
    packet
        .index
        .visit_overlapping(span.serial, span.offset, span.size, &mut |index| {
            invalidations.retain(index);
            let snapshot = &packet.ranges[index];
            // The old index query can include an empty interval strictly
            // inside the requested range. It counted for invalidation order,
            // but never for captured bytes or their omitted count.
            if overlap(
                snapshot.offset,
                snapshot.bytes.len() as u64,
                span.offset,
                span.size,
            ) != 0
            {
                captures.retain(index);
            }
        });
    (captures, invalidations)
}

impl Visibility {
    fn input_facts(&self, span: Span) -> p::Inputs {
        let Some(packet) = &self.active else {
            return p::Inputs::default();
        };
        let (captures, _) = selected(packet, span);
        Self::input_facts_selected(packet, span, &captures)
    }

    fn input_facts_selected(packet: &Packet, span: Span, selected: &Prefix) -> p::Inputs {
        let mut facts = p::Inputs {
            packet_ticket_epoch_cpu_epoch: Some((packet.ticket, packet.epoch, packet.cpu_epoch)),
            captures: Vec::with_capacity(selected.len),
            omitted_captures: selected.total - selected.len,
        };
        for &i in selected.indices() {
            let snapshot = &packet.ranges[i];
            let bytes = overlap(
                snapshot.offset,
                snapshot.bytes.len() as u64,
                span.offset,
                span.size,
            );
            if bytes == 0 {
                continue;
            }
            let invalid: u64 = snapshot
                .invalid
                .iter()
                .map(|r| {
                    overlap(
                        snapshot.offset + r.start as u64,
                        r.len() as u64,
                        span.offset,
                        span.size,
                    )
                })
                .sum();
            let changed = snapshot
                .cpu_changed
                .iter()
                .map(|r| {
                    overlap(
                        snapshot.offset + r.start as u64,
                        r.len() as u64,
                        span.offset,
                        span.size,
                    )
                })
                .sum();
            facts.captures.push(p::Capture {
                serial: snapshot.serial,
                offset: snapshot.offset,
                canonical_version_observed: snapshot.canonical_version,
                source_identity: Arc::as_ptr(&snapshot.bytes.bytes) as usize,
                requested_bytes: bytes,
                valid_bytes: bytes.saturating_sub(invalid),
                cpu_delta_claim_bytes: changed,
            });
        }
        facts
    }

    fn resource_facts(&self, span: Span) -> p::RangeFacts {
        let mut facts = p::RangeFacts::default();
        if let Some(packet) = &self.active {
            // Coverage and invalidation diagnostics consume the same original
            // capture-order query under this visibility observation.
            let (captures, invalidations) = selected(packet, span);
            facts.queued_inputs = Self::input_facts_selected(packet, span, &captures);
            facts.invalidations.reserve_exact(invalidations.len);
            for &i in invalidations.indices() {
                let snapshot = &packet.ranges[i];
                facts.invalidations.push((
                    snapshot.serial,
                    snapshot.offset,
                    snapshot.last_invalidation.clone(),
                    snapshot.first_full_invalidation.clone(),
                ));
            }
        }
        if let Some(history) = self.producers.get(&span.serial) {
            facts.omitted_writers = history.omitted;
            for writer in history
                .records
                .iter()
                .rev()
                .filter(|w| overlap(w.span.offset, w.span.size, span.offset, span.size) != 0)
            {
                if facts.writers.len() == 4 {
                    facts.omitted_writers = facts.omitted_writers.saturating_add(1);
                    continue;
                }
                facts.writers.push(writer.clone());
            }
        }
        facts
    }

    pub(super) fn record_producer(
        &mut self,
        spans: &[Span],
        producer: Arc<p::Producer>,
        kind: &'static str,
        image_views: &[crate::record::AttachedTexture],
    ) {
        for &span in spans {
            let inputs = self.input_facts(span);
            let history = self.producers.entry(span.serial).or_default();
            if history.records.len() == 8 {
                history.records.pop_front();
                history.omitted = history.omitted.saturating_add(1);
            }
            history.records.push_back(Arc::new(p::Writer {
                kind,
                span,
                producer: producer.clone(),
                inputs_before_write: inputs,
                image_views: image_views.iter().take(4).copied().collect(),
                omitted_image_views: image_views.len().saturating_sub(4),
            }));
        }
    }
}

impl Runtime {
    /// Attribution for an already-admitted scalar source, never a proof of
    /// what value the covering producer stored (or that a lane wrote at all).
    pub(in crate::native) fn scalar_writer_class(
        &self,
        span: Span,
    ) -> Option<(&'static str, Option<u64>)> {
        let visibility = self.asynchronous.visibility.lock().ok()?;
        let history = visibility.producers.get(&span.serial)?;
        let latest = history.records.iter().rev().find(|writer| {
            overlap(writer.span.offset, writer.span.size, span.offset, span.size) != 0
        })?;
        if span.offset < latest.span.offset
            || span.offset.checked_add(span.size)?
                > latest.span.offset.checked_add(latest.span.size)?
        {
            return None;
        }
        Some((
            latest.producer.command?.operation,
            latest.producer.epoch.map(|epoch| epoch.0),
        ))
    }

    pub(in crate::native) fn record_image_producer(
        &self,
        spans: &[Span],
        producer: Arc<p::Producer>,
        views: &[crate::record::AttachedTexture],
    ) -> Result<(), Error> {
        self.asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?
            .record_producer(spans, producer, "image-backing-envelope", views);
        Ok(())
    }

    pub(in crate::native) fn resource_provenance(
        &self,
        span: Span,
    ) -> Result<p::RangeFacts, Error> {
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        Ok(visibility.resource_facts(span))
    }

    pub(in crate::native) fn resource_provenances<const N: usize>(
        &self,
        spans: [Option<Span>; N],
    ) -> Result<[Option<p::RangeFacts>; N], Error> {
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        Ok(spans.map(|span| span.map(|span| visibility.resource_facts(span))))
    }
}
