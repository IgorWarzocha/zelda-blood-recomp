//! Error-only source metadata; never a substitute for queued input authority.
use super::*;
use crate::native::DeviceSession;

pub(super) fn unavailable(
    executor: &Executor,
    runtime: &DeviceSession,
    command: Command,
    range: Range,
    span: Span,
    binding: (u64, u64, u64),
) {
    let checkpoint = runtime.queued_native_target_facts(range);
    let native_version = runtime.native_content_version(span.serial, span.offset, span.size);
    let owner = executor.memory.pools.by_id(binding.0);
    let pending = owner.map(|pool| pool.shadow.pending_epoch(&[span]));
    let copies = owner.map(|pool| pool.shadow.input_copy_version(span.offset, span.size));
    let facts = match runtime.resource_provenance(span) {
        Ok(facts) => facts,
        Err(error) => {
            eprintln!(
                "nvn: unavailable ordered pointer authority command={command:?} address={:#x} bytes={} checkpoint={checkpoint:?} native_version={native_version:?} pending={pending:?} copies={copies:?} provenance_error={error:?}",
                range.address, range.size
            );
            return;
        }
    };
    let invalidation = |event: &crate::native::provenance::Invalidation| {
        (
            event.kind,
            event.epoch,
            event.ticket,
            event.offset,
            event.size,
            event
                .producer
                .as_ref()
                .and_then(|producer| producer.command),
        )
    };
    let invalidations: Vec<_> = facts
        .invalidations
        .iter()
        .map(|(_, offset, last, first)| {
            (
                *offset,
                last.as_ref().map(invalidation),
                first.as_ref().map(invalidation),
            )
        })
        .collect();
    let writers: Vec<_> = facts
        .writers
        .iter()
        .map(|writer| {
            (
                writer.kind,
                writer.span.offset,
                writer.span.size,
                writer.producer.command,
                writer.producer.epoch,
                writer
                    .producer
                    .native_sources
                    .iter()
                    .map(|(stage, source)| {
                        (
                            *stage,
                            source
                                .iter()
                                .map(|byte| format!("{byte:02x}"))
                                .collect::<String>(),
                        )
                    })
                    .collect::<Vec<_>>(),
                &writer.inputs_before_write,
            )
        })
        .collect();
    eprintln!(
        "nvn: unavailable ordered pointer authority command={command:?} address={:#x} bytes={} checkpoint={checkpoint:?} native_version={native_version:?} pending={pending:?} copies={copies:?} queued_inputs={:?} invalidations_offset_last_first={invalidations:?} writers_kind_offset_bytes_command_epoch_sources_inputs={writers:?} omitted_writers={}; metadata only, no read or authority granted",
        range.address, range.size, facts.queued_inputs, facts.omitted_writers
    );
}
