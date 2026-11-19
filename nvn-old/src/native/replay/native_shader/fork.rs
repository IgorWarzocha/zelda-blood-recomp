//! Companion operations reuse admitted resources, never a previous GPU verdict.
use super::*;
use crate::native::DeviceSession;
use std::collections::HashMap;

pub(super) struct Snapshot {
    pub arena: Arc<[u8]>,
    pub root: n::RootState,
    pub internal_banks: Vec<(usize, u64, u32)>,
    pub spans: Vec<n::MemorySpan>,
    pub serial: u64,
    pub producer: Arc<crate::native::provenance::Producer>,
}

/// Callers own the compiler-proven domain transform and private resource lifetime.
/// Word offsets are bytes in C0, not offsets in the root-push payload.
pub(in crate::native::replay) struct Fork<'a> {
    pub words: &'a [(usize, u32)],
    /// Disjoint ff00.. tokens naming exact private buffer ranges and permissions.
    pub spans: &'a [(n::MemorySpan, vk::NativeBufferUse)],
    /// Exact old view to private, format-compatible replacement; sampler stays unchanged.
    pub images: &'a HashMap<u64, u64>,
    /// The exact source contract proves every writer is redirected. Original
    /// global spans become read-only; every writable image view must be replaced.
    pub private_writes: Option<n::ScenePostprocessStage>,
    /// Only the exact Neural source may retain its original canonical image writer.
    pub canonical_output: bool,
    pub dispatch_groups: Option<[u32; 3]>,
}

impl Prepared {
    pub(in crate::native::replay) fn driver_bytes(&self) -> Result<&[u8], Error> {
        let snapshot = self.snapshot.as_ref().ok_or(Error::Argument)?;
        let (_, offset, size) = snapshot
            .internal_banks
            .iter()
            .find(|(bank, _, _)| *bank == 0)
            .ok_or(Error::Argument)?;
        let start = usize::try_from(*offset).map_err(|_| Error::Argument)?;
        let end = start.checked_add(*size as usize).ok_or(Error::Argument)?;
        snapshot.arena.get(start..end).ok_or(Error::Argument)
    }
}

impl Executor {
    pub(in crate::native::replay) fn fork_native_shader(
        &mut self,
        runtime: &DeviceSession,
        source: &n::Source,
        original: &Prepared,
        request: Fork<'_>,
        transients: &mut Vec<u64>,
    ) -> Result<Prepared, Error> {
        if source.identity() != original.product.identity {
            return Err(Error::Argument.context("native companion source identity"));
        }
        let snapshot = original.snapshot.as_ref().ok_or(Error::Argument)?;
        let info = original.product.source_plan.analysis.program;
        let private = private_writes(source, original, &request)?;
        let mut root = snapshot.root.clone();
        // Pointer overlays invalidate original hint witnesses. The ordinary
        // complete directory lookup and executed permission guards remain.
        let unchanged_globals = request.words.is_empty()
            && request.spans.is_empty()
            && original.artifact.interface.global_access & n::ACCESS_WRITE == 0;
        if !unchanged_globals {
            root.hint_address = 0;
            root.hint_count = 0;
        }
        let mut arena = snapshot.arena.to_vec();
        overlay(&mut arena, snapshot, &request, info.stage)?;
        let mut spans = snapshot.spans.clone();
        if private && !unchanged_globals {
            for span in &mut spans {
                span.access &= !n::ACCESS_WRITE;
            }
            spans.retain(|span| span.access != 0);
        }
        let mut uses = original.uses.clone();
        for &(span, usage) in request.spans {
            validate_span(&snapshot.spans, &spans, span, usage)?;
            if original.uses.iter().any(|old| old.buffer == usage.buffer) {
                return Err(Error::Argument.context("native companion buffer is not private"));
            }
            let physical = self
                .gpu
                .buffer_device_address(usage.buffer, usage.offset, usage.size)
                .map_err(Error::Renderer)?;
            if physical != span.physical {
                return Err(Error::Argument.context("native companion private BDA"));
            }
            spans.push(span);
            uses.push(vk::NativeBufferUse {
                stages: flags(info.stage),
                ..usage
            });
        }
        memory::normalize_spans(&mut spans)?;
        root.memory_count = u32::try_from(spans.len()).map_err(|_| Error::Argument)?;
        let memory_offset = if spans.is_empty() {
            0
        } else {
            append_state(
                &mut arena,
                &bytes(spans.iter().flat_map(|span| span.words())),
            )?
            .0
        };
        let mut images = Vec::with_capacity(original.images.len());
        for image in &original.images {
            images.push(g::ImageBinding {
                binding: image.binding,
                element: image.element,
                view: image
                    .view
                    .map(|view| request.images.get(&view).copied().unwrap_or(view)),
                sampler: image.sampler,
                storage_write: image.storage_write,
            });
        }
        if request.images.iter().any(|(old, new)| {
            old == new || *new == 0 || !original.images.iter().any(|image| image.view == Some(*old))
        }) {
            return Err(Error::Argument.context("native companion image replacement"));
        }
        let state_specialization = state_specialization::snapshot(info.stage, &root);
        if unchanged_globals && state_specialization != original.state_specialization {
            return Err(Error::Argument.context("native companion changed readonly root metadata"));
        }
        let state = self.id()?;
        let capture = original.product.specialization.fault_capture;
        let mut fault_words =
            vec![0; n::FAULT_WORDS + if capture { n::FAULT_CAPTURE_WORDS } else { 0 }];
        fault_words[0] = 1;
        fault_words[7] = storage_fault::NativeContext::cookie(state);
        let fault_offset = append_state(&mut arena, &bytes(fault_words))?.0;
        let size = arena.len() as u64;
        let mut context = storage_fault::NativeContext::new(
            runtime,
            &mut self.native_fault_mappings,
            &self.active.native_bank_bytes,
            snapshot.serial,
            info,
            &[],
            &[],
            storage_fault::NativeRecording {
                command: snapshot.producer.command,
                replay_epoch: snapshot.producer.epoch,
                recorded: snapshot.producer.recorded,
            },
            storage_fault::NativeContext::detail_requested(
                runtime,
                source.identity(),
                info.stage,
                capture,
            )?,
        );
        let driver = snapshot
            .internal_banks
            .iter()
            .find(|(bank, _, _)| *bank == 0)
            .map(|(_, offset, size)| (*offset, *size));
        if let Some((offset, bytes)) = driver {
            context.driver(&arena[offset as usize..offset as usize + bytes as usize]);
        }
        let mut address = 0;
        self.gpu
            .create_addressed_snapshot_buffer(state, size, |base| {
                address = base;
                for &(bank, offset, bytes) in &snapshot.internal_banks {
                    root.constants[bank] = n::ConstantBank {
                        address: base.checked_add(offset).ok_or(vk::Error::Memory)?,
                        bytes,
                        flags: n::ACCESS_READ,
                    };
                }
                root.memory_address = if root.memory_count == 0 {
                    0
                } else {
                    base.checked_add(memory_offset).ok_or(vk::Error::Memory)?
                };
                root.fault_address = base.checked_add(fault_offset).ok_or(vk::Error::Memory)?;
                arena[..n::ROOT_WORDS * 4].copy_from_slice(&bytes(root.words()));
                Ok(arena)
            })
            .map_err(Error::Renderer)?;
        transients.push(state);
        uses.push(vk::NativeBufferUse {
            buffer: state,
            offset: 0,
            size,
            write: true,
            stages: flags(info.stage),
        });
        context.allocation(state, size, address, fault_offset, &root, &spans, &uses);
        let mut diagnostic_constants =
            crate::native::frame_dump::physical::Constants::new(runtime, source.identity());
        diagnostic_constants.internal(state, address, size, &root);
        Ok(Prepared {
            product: original.product.clone(),
            root: address,
            state_specialization,
            state,
            uses,
            images: images.into(),
            written: if private {
                Vec::new()
            } else {
                original.written.clone()
            },
            image_writes: if private && !request.canonical_output {
                Vec::new()
            } else {
                original.image_writes.clone()
            },
            fault: storage_fault::native_check(
                state,
                fault_offset,
                portable_stage(info.stage),
                source.identity(),
                context,
                capture,
            ),
            driver: driver.map(|(offset, bytes)| (state, offset, u64::from(bytes))),
            diagnostic_constants,
            scene_graph: None,
            diagnostic_image_plan: None,
            snapshot: None,
        })
    }
}

fn private_writes(
    source: &n::Source,
    original: &Prepared,
    request: &Fork<'_>,
) -> Result<bool, Error> {
    if request.canonical_output
        && (request.private_writes != Some(n::ScenePostprocessStage::Neural)
            || original.artifact.interface.global_access & n::ACCESS_WRITE != 0
            || !original.written.is_empty()
            || original.image_writes.len() != 1
            || request.spans.iter().any(|(_, usage)| usage.write)
            || original.images.iter().any(|image| {
                image.storage_write != Some(false)
                    && image
                        .view
                        .is_some_and(|view| request.images.contains_key(&view))
            }))
    {
        return Err(Error::Argument.context("native companion canonical neural output contract"));
    }
    let Some(expected) = request.private_writes else {
        if original.artifact.interface.global_access & n::ACCESS_WRITE != 0
            || !original.written.is_empty()
            || !original.image_writes.is_empty()
            || original
                .images
                .iter()
                .any(|image| image.storage_write == Some(true))
            || request.spans.iter().any(|(_, usage)| usage.write)
        {
            return Err(
                Error::Argument.context("native companion lacks private-write source proof")
            );
        }
        return Ok(false);
    };
    let stage = original.product.source_plan.analysis.program.stage;
    let readonly_vertex = expected == n::ScenePostprocessStage::Composite
        && stage != n::Stage::Fragment
        && stage != n::Stage::Compute
        && original.artifact.interface.global_access & n::ACCESS_WRITE == 0
        && original.image_writes.is_empty()
        && original.written.is_empty()
        && request.words.is_empty()
        && request.spans.is_empty()
        && request.images.is_empty();
    if !readonly_vertex
        && source.scene_postprocess_stage().map_err(compiler_error)? != Some(expected)
    {
        return Err(Error::Argument.context("native companion private-write source proof"));
    }
    if !request.canonical_output
        && original.images.iter().any(|image| {
            image.storage_write != Some(false)
                && image
                    .view
                    .is_some_and(|view| !request.images.contains_key(&view))
        })
    {
        return Err(Error::Argument.context("native companion unprivatized image writer"));
    }
    Ok(true)
}

fn overlay(
    arena: &mut [u8],
    snapshot: &Snapshot,
    request: &Fork<'_>,
    stage: n::Stage,
) -> Result<(), Error> {
    if request.words.is_empty() && request.dispatch_groups.is_none() {
        return Ok(());
    }
    let (_, offset, size) = snapshot
        .internal_banks
        .iter()
        .find(|(bank, _, _)| *bank == 0)
        .ok_or(Error::Argument)?;
    let start = usize::try_from(*offset).map_err(|_| Error::Argument)?;
    let end = start.checked_add(*size as usize).ok_or(Error::Argument)?;
    let driver = arena.get_mut(start..end).ok_or(Error::Argument)?;
    let mut offsets = std::collections::HashSet::new();
    for &(offset, word) in request.words {
        if offset < 16 || offset & 3 != 0 || !offsets.insert(offset) {
            return Err(Error::Argument.context("native companion C0 overlay offset"));
        }
        driver
            .get_mut(offset..offset.checked_add(4).ok_or(Error::Argument)?)
            .ok_or(Error::Argument)?
            .copy_from_slice(&word.to_le_bytes());
    }
    if let Some(groups) = request.dispatch_groups {
        if stage != n::Stage::Compute || groups.contains(&0) {
            return Err(Error::Argument);
        }
        driver
            .get_mut(4..16)
            .ok_or(Error::Argument)?
            .copy_from_slice(&bytes(groups));
    }
    Ok(())
}

fn validate_span(
    original: &[n::MemorySpan],
    current: &[n::MemorySpan],
    span: n::MemorySpan,
    usage: vk::NativeBufferUse,
) -> Result<(), Error> {
    let end = span.guest.checked_add(span.bytes).ok_or(Error::Argument)?;
    if span.guest < 0xff00_0000_0000_0000
        || span.bytes == 0
        || span.bytes > u64::from(u32::MAX)
        || span.bytes != usage.size
        || span.access == 0
        || span.access & !(n::ACCESS_READ | n::ACCESS_WRITE) != 0
        || usage.write != (span.access & n::ACCESS_WRITE != 0)
        || span.physical.checked_add(span.bytes).is_none()
        || original.iter().chain(current).any(|old| {
            old.guest
                .checked_add(old.bytes)
                .is_none_or(|old_end| span.guest < old_end && old.guest < end)
        })
    {
        return Err(Error::Argument.context("native companion private span"));
    }
    Ok(())
}
