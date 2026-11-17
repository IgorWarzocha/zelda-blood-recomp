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
    operation: Vec<(u64, u64)>,
    counts: [u64; 6],
    requests: u64,
    reused_bytes: u64,
    contained: u64,
}

impl Selections {
    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.operation.clear();
    }

    pub(super) fn begin_operation(&mut self) {
        self.operation.clear();
    }

    fn remember_operation(&mut self, key: (u64, u64)) {
        if !self.operation.contains(&key) {
            self.operation.push(key);
        }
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
        // Constant-bank admission often already selected the complete CPU
        // source of a later narrow global window. Search only this operation's
        // selected owners, never the long packet's accumulated range history.
        let selected = self
            .entries
            .get(&key)
            .map(|selection| (key, selection, 0))
            .or_else(|| {
                self.operation.iter().find_map(|&original| {
                    let delta = key.0.checked_sub(original.0)?;
                    if delta > original.1 || key.1 > original.1 - delta {
                        return None;
                    }
                    self.entries
                        .get(&original)
                        .map(|selection| (original, selection, delta))
                })
            });
        let (original, result) = match selected {
            Some((original, selection, delta)) => (
                original,
                selection.binding(
                    executor,
                    runtime,
                    readonly,
                    kind,
                    transients,
                    (delta, key.1),
                )?,
            ),
            None => (key, ResultKind::Missing),
        };
        let (reason, binding) = match result {
            ResultKind::Ready(binding) => {
                self.reused_bytes = self.reused_bytes.saturating_add(binding.2);
                self.contained += u64::from(original != key);
                self.remember_operation(original);
                (0, Some(binding))
            }
            ResultKind::Missing => (1, None),
            ResultKind::Mapping => (2, None),
            ResultKind::Source => (3, None),
            ResultKind::Expired => (4, None),
            ResultKind::Operation => (5, None),
        };
        if (2..=4).contains(&reason) {
            self.entries.remove(&original);
        }
        self.requests += 1;
        self.counts[reason] += 1;
        if self.requests.is_power_of_two() {
            eprintln!(
                "nvn: immutable CPU input selections requests={} reused={} absent={} mapping_changed={} source_changed={} expired={} operation_fallbacks={} retained={} requested_bytes_reused={} contained={}; original weak CPU source and exact revision, fresh range/readonly/chunk admission; queued plans avoided, no pool or packet-source grant",
                self.requests,
                self.counts[0],
                self.counts[1],
                self.counts[2],
                self.counts[3],
                self.counts[4],
                self.counts[5],
                self.entries.len(),
                self.reused_bytes,
                self.contained,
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
            self.clear();
        }
        self.entries.insert(
            key,
            Selection {
                span,
                mapping,
                revision,
                bytes: Arc::downgrade(&part.bytes),
                offset: part.offset,
                cpu_changed: part.cpu_changed,
                completed_gpu: part.completed_gpu,
            },
        );
        self.remember_operation(key);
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
        (delta, size): (u64, u64),
    ) -> Result<ResultKind, Error> {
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
        if delta > self.span.size || size > self.span.size - delta {
            return Err(Error::Argument);
        }
        let span = Span {
            offset: self.span.offset.checked_add(delta).ok_or(Error::Argument)?,
            size,
            cpu_address: self
                .span
                .cpu_address
                .map(|address| address.checked_add(delta).ok_or(Error::Argument))
                .transpose()?,
            ..self.span
        };
        // Fresh counter/image/alias and health gates still precede selection.
        // Only the actual physical consumer needs pool protection/residency.
        let source = executor.range_source_span(runtime, span)?;
        let original = source.binding();
        // A clipped version cannot be compared with the original maximum.
        // Keep the whole admitted source's revision, including its unused tail.
        let Some(after) = runtime.queued_input_range_revision(self.span)? else {
            return Ok(ResultKind::Source);
        };
        if !inputs::Inputs::Cpu.same_source(self.revision, after) {
            return Ok(ResultKind::Source);
        }
        let part = CapturedInputPart {
            bytes,
            offset: self
                .offset
                .checked_add(usize::try_from(delta).map_err(|_| Error::Argument)?)
                .ok_or(Error::Argument)?,
            output: 0..size,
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
