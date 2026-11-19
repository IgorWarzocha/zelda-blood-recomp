//! Resolve exact handle words before admitting an entire opaque directory.
use super::super::images::{HandleSelection, guest_constants};
use super::*;
use crate::native::DeviceSession;
use crate::native::replay::image_receipt::Reason;
use std::collections::BTreeMap;

pub(in crate::native::replay::native_shader) fn resolve(
    executor: &mut Executor,
    runtime: &DeviceSession,
    source: &n::Source,
    analysis: &n::Analysis,
    banks: &mut Banks,
) -> Result<BTreeMap<u32, Option<HandleSelection>>, Error> {
    if analysis.image_handle_sources.is_empty() && guest_constants(analysis).next().is_none() {
        banks.handle_recovery = Reason::NoFacts;
        return Ok(BTreeMap::new());
    }
    let Some(inputs) = banks.handle_inputs.clone() else {
        return Ok(BTreeMap::new());
    };
    let mut retry = true;
    loop {
        let read = match inputs.begin(executor, runtime, source.identity())? {
            Ok(read) => read,
            Err(reason) => {
                banks.handle_recovery = reason;
                return Ok(BTreeMap::new());
            }
        };
        let (result, reason) = recover(executor, runtime, source, analysis, banks, &read)?;
        if retry && reason == Reason::RevisionChanged {
            // Lost either closing witness. Discard every observed handle and
            // repeat once with fresh scalar dependencies, not a renewed CPU cut.
            retry = false;
            continue;
        }
        banks.handle_recovery = reason;
        return Ok(result);
    }
}

fn recover(
    executor: &mut Executor,
    runtime: &DeviceSession,
    source: &n::Source,
    analysis: &n::Analysis,
    banks: &mut Banks,
    inputs: &super::super::images::HandleRead<'_>,
) -> Result<(BTreeMap<u32, Option<HandleSelection>>, Reason), Error> {
    let revision = runtime
        .queued_input_revision()?
        .map(|(ticket, cpu, writes, _)| (ticket, cpu, writes));
    let cached_bounds = std::mem::take(&mut executor.native_scalar_bounds);
    let mut values = values::Words::new(
        executor,
        runtime,
        source,
        analysis.program,
        banks,
        None,
        cached_bounds,
    );
    values.image_inputs(inputs);
    let mut result = BTreeMap::new();
    let mut reason = Reason::Resolved;
    let outcome = (|| {
        let mut resolved = Vec::<(&n::ImageHandleValue, Option<HandleSelection>)>::new();
        for fact in &analysis.image_handle_sources {
            let value =
                if let Some((_, value)) = resolved.iter().find(|(old, _)| *old == &fact.value) {
                    value.clone()
                } else {
                    let value = match values.image_handle(&fact.value)? {
                        Ok(word) => Some(word),
                        Err(rejected) => {
                            if reason == Reason::Resolved {
                                reason = rejected;
                            }
                            None
                        }
                    };
                    resolved.push((&fact.value, value.clone()));
                    value
                };
            // Source-CFG collection must agree even if a consumer was encountered
            // more than once. Conflicts retain the ordinary opaque directory.
            result
                .entry(fact.instruction)
                .and_modify(|old| {
                    if *old != value {
                        if reason == Reason::Resolved {
                            reason = Reason::Conflict;
                        }
                        *old = None;
                    }
                })
                .or_insert(value);
        }
        // Direct guest constant-bank handles have the same four-byte producer
        // dependency as a scalar recovered through a register. Their source
        // syntax must not force whole-directory admission when only a queued
        // GPU word is missing. Immediate and patched host banks stay separate.
        for (instruction, bank, byte) in guest_constants(analysis) {
            let value = match values.image_constant(bank, byte)? {
                Ok(value) => Some(value),
                Err(rejected) => {
                    if reason == Reason::Resolved {
                        reason = rejected;
                    }
                    None
                }
            };
            result.insert(instruction, value);
        }
        if !inputs.current(executor, runtime)?
            || runtime
                .queued_input_revision()?
                .map(|(ticket, cpu, writes, _)| (ticket, cpu, writes))
                != revision
        {
            result.clear();
            reason = Reason::RevisionChanged;
        }
        Ok((result, reason))
    })();
    let missing = values.take_missing();
    executor.native_scalar_bounds = values.into_bounds();
    let (mut result, mut reason) = outcome?;
    if reason != Reason::RevisionChanged && !missing.is_empty() {
        // Each missing word passed the operation's readonly/attachment gate.
        // The ordinary scalar continuation records exact ordered sources and
        // parks this command before any of its guest GPU operations execute.
        // Resumption rereads the proof and consumes only fault-checked bytes.
        request_missing(executor, runtime, source.identity(), missing)?;
        if !inputs.current(executor, runtime)?
            || runtime
                .queued_input_revision()?
                .map(|(ticket, cpu, writes, _)| (ticket, cpu, writes))
                != revision
        {
            result.clear();
            reason = Reason::RevisionChanged;
        }
    }
    Ok((result, reason))
}

fn request_missing(
    executor: &mut Executor,
    runtime: &DeviceSession,
    source: [u8; 32],
    missing: Vec<Range>,
) -> Result<(), Error> {
    let mut transients = Vec::new();
    let result = executor.request_native_pointer_reads(
        runtime,
        PointerReadCaller::ImageHandle,
        source,
        missing,
        &mut transients,
    );
    if !result.as_ref().is_err_and(|error| error.renderer_failure()) {
        // Sealed copies/readbacks retain their physical owners through actual
        // completion, including when the unchanged consumer is suspended.
        for id in transients {
            executor.gpu.destroy_buffer(id).map_err(Error::Renderer)?;
        }
    }
    result
}
