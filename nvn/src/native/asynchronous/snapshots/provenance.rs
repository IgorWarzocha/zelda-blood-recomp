//! Metadata only: bounded producer history and exact queued-coverage facts.
use super::*;
use crate::native::{provenance as p, virtual_pool::Span};
use std::sync::Arc;

fn overlap(a: u64, n: u64, b: u64, m: u64) -> u64 {
    a.saturating_add(n)
        .min(b.saturating_add(m))
        .saturating_sub(a.max(b))
}

impl Visibility {
    fn input_facts(&self, span: Span) -> p::Inputs {
        let Some(packet) = &self.active else {
            return p::Inputs::default();
        };
        let mut facts = p::Inputs {
            packet_ticket_epoch_cpu_epoch: Some((packet.ticket, packet.epoch, packet.cpu_epoch)),
            ..Default::default()
        };
        for snapshot in &packet.ranges {
            if snapshot.serial != span.serial {
                continue;
            }
            let bytes = overlap(
                snapshot.offset,
                snapshot.bytes.len() as u64,
                span.offset,
                span.size,
            );
            if bytes == 0 {
                continue;
            }
            if facts.captures.len() == 4 {
                facts.omitted_captures += 1;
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
            history.records.push_back(p::Writer {
                kind,
                span,
                producer: producer.clone(),
                inputs_before_write: inputs,
                image_views: image_views.iter().take(4).copied().collect(),
                omitted_image_views: image_views.len().saturating_sub(4),
            });
        }
    }
}

impl Runtime {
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
        let mut facts = p::RangeFacts {
            queued_inputs: visibility.input_facts(span),
            ..Default::default()
        };
        if let Some(history) = visibility.producers.get(&span.serial) {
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
        if let Some(packet) = &visibility.active {
            for snapshot in packet
                .ranges
                .iter()
                .filter(|s| {
                    s.serial == span.serial
                        && overlap(s.offset, s.bytes.len() as u64, span.offset, span.size) != 0
                })
                .take(4)
            {
                facts.invalidations.push((
                    snapshot.serial,
                    snapshot.offset,
                    snapshot.last_invalidation.clone(),
                    snapshot.first_full_invalidation.clone(),
                ));
            }
        }
        Ok(facts)
    }
}
