//! Retained complete CPU selection, never a pool copy or operation permission.
use super::*;
use crate::native::replay::readonly_storage::InputPlan;
use std::sync::{Arc, Weak};

struct Selection {
    span: Span,
    mapping: u64,
    revision: Revision,
    bytes: Weak<Vec<u8>>,
    offset: usize,
    output: std::ops::Range<u64>,
    cpu_changed: bool,
    completed_gpu: bool,
}

enum ResultKind {
    Ready((u64, u64, u64)),
    Missing,
    Mapping,
    Source,
    Expired,
    Operation,
}

#[derive(Default)]
pub(super) struct Selections {
    entries: FastMap<(u64, u64), Selection>,
    counts: [u64; 6],
    requests: u64,
    reused_bytes: u64,
}

impl Selections {
    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }

    pub(super) fn reuse(
        &mut self,
        executor: &mut Executor,
        runtime: &Runtime,
        key: (u64, u64),
        readonly: &ReadOnlyInputs,
        kind: InputKind,
        transients: &mut Vec<u64>,
    ) -> Result<Option<(u64, u64, u64)>, Error> {
        let result = match self.entries.get(&key) {
            Some(selection) => selection.binding(executor, runtime, readonly, kind, transients)?,
            None => ResultKind::Missing,
        };
        let (reason, binding) = match result {
            ResultKind::Ready(binding) => {
                self.reused_bytes = self.reused_bytes.saturating_add(binding.2);
                (0, Some(binding))
            }
            ResultKind::Missing => (1, None),
            ResultKind::Mapping => (2, None),
            ResultKind::Source => (3, None),
            ResultKind::Expired => (4, None),
            ResultKind::Operation => (5, None),
        };
        if (2..=4).contains(&reason) {
            self.entries.remove(&key);
        }
        self.requests += 1;
        self.counts[reason] += 1;
        if self.requests.is_power_of_two() {
            eprintln!(
                "nvn: immutable CPU input selections requests={} reused={} absent={} mapping_changed={} source_changed={} expired={} operation_fallbacks={} retained={} requested_bytes_reused={}; original weak CPU source and exact revision, fresh range/readonly/chunk admission; queued plans avoided, no pool or packet-source grant",
                self.requests,
                self.counts[0],
                self.counts[1],
                self.counts[2],
                self.counts[3],
                self.counts[4],
                self.counts[5],
                self.entries.len(),
                self.reused_bytes,
            );
        }
        Ok(binding)
    }

    pub(super) fn retain(
        &mut self,
        runtime: &Runtime,
        key: (u64, u64),
        span: Span,
        mapping: u64,
        revision: Option<Revision>,
        plan: &InputPlan,
    ) -> Result<(), Error> {
        let Some(part) = plan.single_cpu_input(span.size) else {
            return Ok(());
        };
        let Some(revision) = revision else {
            return Ok(());
        };
        if mapping != runtime.pool_catalog()?.mapping_generation() {
            return Ok(());
        }
        let Some(current) = runtime.queued_input_range_revision(span)? else {
            return Ok(());
        };
        if !inputs::Inputs::Cpu.same_source(revision, current) {
            return Ok(());
        }
        if self.entries.len() >= LIMIT {
            self.entries.clear();
        }
        self.entries.insert(
            key,
            Selection {
                span,
                mapping,
                revision,
                bytes: Arc::downgrade(&part.bytes),
                offset: part.offset,
                output: part.output.clone(),
                cpu_changed: part.cpu_changed,
                completed_gpu: part.completed_gpu,
            },
        );
        Ok(())
    }
}

impl Selection {
    fn binding(
        &self,
        executor: &mut Executor,
        runtime: &Runtime,
        readonly: &ReadOnlyInputs,
        kind: InputKind,
        transients: &mut Vec<u64>,
    ) -> Result<ResultKind, Error> {
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "immutable-input-reuse",
            "source-revision",
        );
        if self.mapping != runtime.pool_catalog()?.mapping_generation() {
            return Ok(ResultKind::Mapping);
        }
        let Some(before) = runtime.queued_input_range_revision(self.span)? else {
            return Ok(ResultKind::Source);
        };
        if !inputs::Inputs::Cpu.same_source(self.revision, before) {
            return Ok(ResultKind::Source);
        }
        let Some(bytes) = self.bytes.upgrade() else {
            return Ok(ResultKind::Expired);
        };
        // Fresh counter/image/alias and health gates still precede selection.
        // Only the actual physical consumer needs pool protection/residency.
        timing.advance("live-source-gates");
        let source = executor.range_source_span(runtime, self.span)?;
        let original = source.binding();
        timing.resource(original.0, original.2);
        timing.advance("source-revalidation");
        let Some(after) = runtime.queued_input_range_revision(self.span)? else {
            return Ok(ResultKind::Source);
        };
        if !inputs::Inputs::Cpu.same_source(self.revision, after) {
            return Ok(ResultKind::Source);
        }
        timing.advance("immutable-binding");
        let part = CapturedInputPart {
            bytes,
            offset: self.offset,
            output: self.output.clone(),
            cpu_changed: self.cpu_changed,
            completed_gpu: self.completed_gpu,
        };
        // The original complete CPU source survived this cut's exact mutation
        // checks. Operation permission and physical chunk membership are fresh.
        // Neither successful validation nor layout history renews its revision.
        Ok(
            match readonly.selected_binding(executor, runtime, kind, original, &part, transients)? {
                Some(binding) => {
                    source.replaced_by_immutable();
                    ResultKind::Ready(binding)
                }
                None => ResultKind::Operation,
            },
        )
    }
}
