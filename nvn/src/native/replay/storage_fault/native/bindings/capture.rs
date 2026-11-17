//! Flat, bounded views of facts already observed for this preparation.
use super::Observed;
use crate::native::provenance::{Inputs, Invalidation, Producer, RangeFacts};
use std::fmt::Write as _;

const BOUNDS: usize = 4;
const ROWS: usize = 8;

pub(in crate::native::replay) struct CapturedBindings {
    bounds: Vec<CapturedBound>,
    omitted: usize,
}

struct CapturedBound {
    bound: super::Bound,
    provenance: Option<CapturedFacts>,
    error: Option<String>,
}

struct CapturedFacts {
    facts: RangeFacts,
    omitted_invalidations: usize,
}

impl Observed {
    pub(in crate::native::replay) fn capture(&self) -> CapturedBindings {
        CapturedBindings {
            bounds: self
                .geometry
                .bounds
                .iter()
                .take(BOUNDS)
                .enumerate()
                .map(|(index, bound)| {
                    let facts = self.facts.as_ref();
                    CapturedBound {
                        bound: bound.clone(),
                        provenance: facts
                            .and_then(|facts| facts.provenance.get(index))
                            .and_then(Option::as_ref)
                            .map(CapturedFacts::new),
                        error: bound
                            .first_span
                            .is_some()
                            .then(|| facts.and_then(|facts| facts.error.clone()))
                            .flatten(),
                    }
                })
                .collect(),
            omitted: self.geometry.bounds.len().saturating_sub(BOUNDS),
        }
    }
}

impl CapturedFacts {
    fn new(facts: &RangeFacts) -> Self {
        let inputs = &facts.queued_inputs;
        Self {
            facts: RangeFacts {
                queued_inputs: Inputs {
                    packet_ticket_epoch_cpu_epoch: inputs.packet_ticket_epoch_cpu_epoch,
                    captures: inputs.captures.iter().take(ROWS).cloned().collect(),
                    omitted_captures: inputs
                        .omitted_captures
                        .saturating_add(inputs.captures.len().saturating_sub(ROWS)),
                },
                invalidations: facts.invalidations.iter().take(ROWS).cloned().collect(),
                writers: facts.writers.iter().take(ROWS).cloned().collect(),
                omitted_writers: facts
                    .omitted_writers
                    .saturating_add(facts.writers.len().saturating_sub(ROWS) as u64),
            },
            omitted_invalidations: facts.invalidations.len().saturating_sub(ROWS),
        }
    }
}

impl CapturedBindings {
    pub(in crate::native::replay) fn append_capture(&self, output: &mut String) {
        let _ = writeln!(
            output,
            "bound_limits bounds={BOUNDS} captures={ROWS} invalidations={ROWS} writers={ROWS} native_sources={ROWS} omitted_bounds={}",
            self.omitted
        );
        for (index, capture) in self.bounds.iter().enumerate() {
            let bound = &capture.bound;
            let _ = writeln!(
                output,
                "bound index={index} kind={} slot={} driver_byte={:#x} guest_start={:#x} guest_end_exclusive={:#x?} bytes={} pool={:#x?} first_span={:#x?}",
                bound.kind,
                bound.slot,
                bound.driver_byte,
                bound.guest_start,
                bound.guest_end_exclusive,
                bound.bytes,
                bound.pool,
                bound.first_span
            );
            let _ = writeln!(
                output,
                "bound_provenance index={index} available={} error={:?}",
                capture.provenance.is_some(),
                capture.error
            );
            if let Some(facts) = &capture.provenance {
                append_facts(output, &facts.facts, facts.omitted_invalidations);
            }
        }
    }
}

fn append_inputs(output: &mut String, inputs: &Inputs) {
    let _ = writeln!(
        output,
        "queued_inputs cut={:?} captures={} omitted_captures={}",
        inputs.packet_ticket_epoch_cpu_epoch,
        inputs.captures.len().min(ROWS),
        inputs
            .omitted_captures
            .saturating_add(inputs.captures.len().saturating_sub(ROWS))
    );
    for capture in inputs.captures.iter().take(ROWS) {
        let _ = writeln!(output, "queued_capture={capture:#x?}");
    }
}

fn append_producer(output: &mut String, producer: Option<&Producer>) {
    let Some(producer) = producer else {
        let _ = writeln!(output, "producer=None");
        return;
    };
    let _ = writeln!(
        output,
        "producer command={:#x?} compute_key={:?} native_sources={:02x?} omitted_native_sources={} native_pipeline={:?} bound_programs={:#x?} epoch={:?} recorded={:?} pipeline_inputs_not_expanded=true",
        producer.command,
        producer.compute_key,
        &producer.native_sources[..producer.native_sources.len().min(ROWS)],
        producer.native_sources.len().saturating_sub(ROWS),
        producer
            .native_pipeline
            .as_ref()
            .map(|pipeline| pipeline.pipeline),
        producer.bound_programs,
        producer.epoch,
        producer.recorded
    );
}

fn append_invalidation(output: &mut String, name: &str, value: Option<&Invalidation>) {
    let Some(value) = value else {
        let _ = writeln!(output, "{name}=None");
        return;
    };
    let _ = writeln!(
        output,
        "{name} kind={} epoch={} ticket={:?} serial={} offset={} size={} producer_metadata_retired={}",
        value.kind,
        value.epoch,
        value.ticket,
        value.serial,
        value.offset,
        value.size,
        value.producer_metadata_retired
    );
    append_producer(output, value.producer.as_deref());
}

fn append_facts(output: &mut String, facts: &RangeFacts, omitted_invalidations: usize) {
    append_inputs(output, &facts.queued_inputs);
    let _ = writeln!(
        output,
        "range_facts invalidations={} omitted_invalidations={} writers={} omitted_writers={}",
        facts.invalidations.len().min(ROWS),
        omitted_invalidations.saturating_add(facts.invalidations.len().saturating_sub(ROWS)),
        facts.writers.len().min(ROWS),
        facts
            .omitted_writers
            .saturating_add(facts.writers.len().saturating_sub(ROWS) as u64)
    );
    for (serial, offset, last, first_full) in facts.invalidations.iter().take(ROWS) {
        let _ = writeln!(
            output,
            "invalidation_snapshot serial={serial} offset={offset}"
        );
        append_invalidation(output, "last_invalidation", last.as_ref());
        append_invalidation(output, "first_full_invalidation", first_full.as_ref());
    }
    for writer in facts.writers.iter().take(ROWS) {
        let _ = writeln!(
            output,
            "writer kind={} span={:#x?} image_views_not_expanded={} inputs_before_write_not_expanded=true",
            writer.kind,
            writer.span,
            writer
                .omitted_image_views
                .saturating_add(writer.image_views.len())
        );
        append_producer(output, Some(writer.producer.as_ref()));
    }
}
