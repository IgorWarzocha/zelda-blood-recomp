//! Qualify original render bodies whose guest writes are covered by a device gate.
use super::{Compiled, Product, Program, Source, preparation::PreparationPoll};
use crate::{
    Device, DrawArgs, LaunchMaterials,
    commands::{CopyOrigin, Op},
};
use std::sync::Arc;

pub enum PredicatePreparation {
    Ready(PredicateSource),
    Metadata(PredicateMetadata),
    Declined(&'static str),
}

/// Original pending recording. Its caller is already subscribed to the
/// recording pool's progress notification. Readiness is not a gate verdict.
pub struct PredicateMetadata(Program);

/// Prepared, supported body under the current ordered device cut. The live
/// resource owner still chooses its materials and qualifies old bytes.
pub struct PredicateSource(Program);

impl PredicateMetadata {
    pub fn result_available(&self) -> bool {
        self.0.recording_result_available()
    }

    pub fn identity(&self) -> u64 {
        Arc::as_ptr(&self.0.0) as usize as u64
    }
}

impl Program {
    /// Fast whole-program check before per-gate operand binding. Returns
    /// `false` when the source has zero raw writers.
    pub fn has_predicate_operand_writers(&self) -> bool {
        let source = &self.0.source;
        if let Some(meta) = source.sealed_metadata() {
            return !meta.publication.raw_writers.is_empty();
        }
        source.predicate_pieces.writes_raw(0, u64::MAX)
            || source.ops.iter().any(|op| {
                let Op::Launch(launch) = op else { return false };
                launch
                    .physical_accesses()
                    .potential_writers()
                    .next()
                    .is_some()
            })
    }

    /// Classify the condition before qualifying any source it may suppress.
    /// An unsealed window keeps its original, unmerged byte operands.
    pub fn writes_predicate_operand(&self, start: u64, end: u64) -> bool {
        let source = &self.0.source;
        if let Some(meta) = source.sealed_metadata() {
            return meta.publication.raw_writers.overlaps(start, end);
        }
        source.predicate_pieces.writes_raw(start, end)
            || source.ops.iter().any(|op| {
                let Op::Launch(launch) = op else { return false };
                launch
                    .physical_accesses()
                    .potential_writers()
                    .any(|a| a.address < end && start < a.address + a.size)
            })
    }

    /// Produce a fresh source key and exact input footprint before any live
    /// qualification or writer authority is lent to the remaining operations.
    pub fn without_cpu_skips(
        &self,
        device: &Device,
        skips: &[std::ops::Range<usize>],
    ) -> Result<Option<Self>, crate::Error> {
        let source = &self.0.source;
        if !Arc::ptr_eq(&self.0.ctx, device.context()) || source.window_extent.is_some() {
            return Err(crate::Error::Invalid(
                "invalid conditional source projection",
            ));
        }
        let mut recording = device.begin_recording();
        // Gated pieces are draws and their private setup. Every timestamp
        // report is unconditional and keeps its original slot ordinal.
        recording.timestamp_count = source.timestamp_count;
        source
            .predicate_pieces
            .project(&source.ops, skips, &mut recording)?;
        platform::frame_trace::event(
            "nvn_predicate_projection",
            format_args!(
                "source={} skipped_pieces={} original_ops={} live_ops={}",
                source.identity,
                skips.len(),
                source.ops.len(),
                recording.ops.len(),
            ),
        );
        if recording.ops.is_empty() {
            return Ok(None);
        }
        device.finish_linkable(recording).map(Some)
    }

    /// Static body eligibility only. Uploads, mappings, live target contents
    /// and actual operands still belong to ordered admission.
    pub fn has_predicate_source_shape(&self) -> bool {
        self.0.source.predicate_shape().is_ok()
    }

    pub fn prepare_predicate_batch(
        &self,
        device: &Device,
        ranges: &[std::ops::Range<usize>],
    ) -> PredicatePreparation {
        use PredicatePreparation as P;
        if !device.caps().conditional_rendering {
            return P::Declined("capability");
        }
        match self.poll_preparation(None) {
            Ok(PreparationPoll::Ready(body)) => match shape_ranges(&body, device, ranges) {
                Ok(()) => P::Ready(PredicateSource(body)),
                Err(reason) => P::Declined(reason),
            },
            Ok(PreparationPoll::Recording) => {
                if ranges_shape(&self.0.source, ranges).is_err() {
                    return P::Declined("draw-preparation-unsupported");
                }
                match self.0.source.uploads_ready() {
                    Ok(true) => P::Metadata(PredicateMetadata(self.clone())),
                    Ok(false) => P::Declined("draw-upload-pending"),
                    Err(_) => P::Declined("draw-preparation-error"),
                }
            }
            Ok(PreparationPoll::Pipeline) => P::Declined("draw-pipeline-pending"),
            Ok(PreparationPoll::Upload) => P::Declined("draw-upload-pending"),
            Err(_) => P::Declined("draw-preparation-error"),
        }
    }

    pub fn prepare_predicate(&self, device: &Device) -> PredicatePreparation {
        use PredicatePreparation as P;
        if !device.caps().conditional_rendering {
            return P::Declined("capability");
        }
        match self.poll_preparation(None) {
            Ok(PreparationPoll::Ready(body)) => match shape(&body, device) {
                Ok(()) => P::Ready(PredicateSource(body)),
                Err(reason) => P::Declined(reason),
            },
            Ok(PreparationPoll::Recording) => {
                // Subscribe only for independent sealing we can actually use.
                // The immutable operation shape does not need sealed metadata.
                if self.0.source.predicate_shape().is_err() {
                    return P::Declined("draw-preparation-unsupported");
                }
                match self.0.source.uploads_ready() {
                    Ok(true) => P::Metadata(PredicateMetadata(self.clone())),
                    Ok(false) => P::Declined("draw-upload-pending"),
                    Err(_) => P::Declined("draw-preparation-error"),
                }
            }
            Ok(PreparationPoll::Pipeline) => P::Declined("draw-pipeline-pending"),
            Ok(PreparationPoll::Upload) => P::Declined("draw-upload-pending"),
            Err(_) => P::Declined("draw-preparation-error"),
        }
    }
}

/// Own the exact successful operation-local selection, without asking an
/// unused captured catalogue row to become ready.
impl PredicateSource {
    pub fn program(&self) -> &Program {
        &self.0
    }

    pub fn cpu_inputs(&self) -> &crate::CpuInputs {
        &self.0.0.source.metadata().cpu
    }

    /// Validate operation-local material positions and source bindings without
    /// running `Launch::bind_materials` synchronously. The caller retains
    /// `choices` and forwards them to `OrderedBatch::append_observed_owned` so
    /// `RecordingPool` workers resolve the bindings off the queue thread.
    pub fn select_deferred(
        self,
        choices: &[LaunchMaterials],
    ) -> Result<crate::PredicateDraw, &'static str> {
        let body = &self.0.0;
        let positions = &body.source.metadata().late_launches;
        if positions.len() != choices.len() {
            return Err("draw-selected-positions");
        }
        for (&position, choice) in positions.iter().zip(choices) {
            if position != choice.at {
                return Err("draw-selected-positions");
            }
            let Op::Launch(launch) = &body.source.ops[choice.at] else {
                return Err("draw-selected-operation");
            };
            let mut bindings = choice.bindings.iter();
            for material in launch.materials().iter().flatten() {
                if material.ordered_count() != 0
                    && !bindings
                        .next()
                        .is_some_and(|b| b.matches_source(material))
                {
                    return Err("draw-selected-binding");
                }
            }
            if bindings.next().is_some() {
                return Err("draw-selected-binding");
            }
        }
        Ok(crate::PredicateDraw {
            original: self.0,
            launches: Vec::new(),
        })
    }

    pub fn select(
        self,
        choices: Vec<LaunchMaterials>,
    ) -> Result<crate::PredicateDraw, &'static str> {
        let body = &self.0.0;
        let positions = &body.source.metadata().late_launches;
        if positions.len() != choices.len() {
            return Err("draw-selected-positions");
        }
        let launches = positions
            .iter()
            .zip(choices)
            .map(|(&position, choice)| {
                if position != choice.at {
                    return Err("draw-selected-positions");
                }
                let Op::Launch(launch) = &body.source.ops[choice.at] else {
                    return Err("draw-selected-operation");
                };
                launch
                    .bind_materials(&choice.bindings)
                    .map(Op::Launch)
                    .map_err(|_| "draw-selected-binding")
            })
            .collect::<Result<Vec<_>, _>>()?;
        // Every late launch is covered by the exact position check above.
        // Other launches already own their checked binding from construction.
        Ok(crate::PredicateDraw {
            original: self.0,
            launches,
        })
    }
}

fn shape_ranges(
    program: &Program,
    device: &Device,
    ranges: &[std::ops::Range<usize>],
) -> Result<(), &'static str> {
    let body = &program.0;
    if !Arc::ptr_eq(&body.ctx, device.context()) || body.validate(&device.maps).is_err() {
        return Err("draw-mapping");
    }
    if !body._bridges.is_empty() || !body._launches.is_empty() || !body.tail.is_empty() {
        return Err("draw-linked");
    }
    if body.is_gated() {
        return Err("draw-nested-gate");
    }
    ranges_shape(&body.source, ranges)?;
    if program
        .texture_writes()
        .iter()
        .any(|access| !access.surface.has_contents())
    {
        return Err("uninitialized-target");
    }
    Ok(())
}

fn ranges_shape(source: &Source, ranges: &[std::ops::Range<usize>]) -> Result<(), &'static str> {
    if source.window_extent.is_some() {
        return Err("draw-grouping");
    }
    for range in ranges {
        if range.is_empty() || range.end > source.ops.len() {
            return Err("draw-empty");
        }
        ops_shape(&source.ops[range.clone()])?;
    }
    Ok(())
}

fn shape(program: &Program, device: &Device) -> Result<(), &'static str> {
    let body = &program.0;
    if !Arc::ptr_eq(&body.ctx, device.context()) || body.validate(&device.maps).is_err() {
        return Err("draw-mapping");
    }
    // with_gpu_gate retains this original source. Already linked physical
    // products must not lose their replacements, bridges or later fragments.
    if !body._bridges.is_empty() || !body._launches.is_empty() || !body.tail.is_empty() {
        return Err("draw-linked");
    }
    if body.is_gated() {
        return Err("draw-nested-gate");
    }
    // Operation shape belongs to the sealed source, including permanent
    // declines. Reuse it without borrowing an old map, upload or image verdict.
    body.source.predicate_shape()?;
    // A skipped writer preserves the existing image version. The host also
    // qualifies exact raw writes and rejects representation changes that
    // cannot preserve the original version. This fact remains invocation-local.
    if program
        .texture_writes()
        .iter()
        .any(|access| !access.surface.has_contents())
    {
        return Err("uninitialized-target");
    }
    Ok(())
}

impl Source {
    fn predicate_shape(&self) -> Result<(), &'static str> {
        *self.predicate_shape.get_or_init(|| source_shape(self))
    }
}

fn source_shape(source: &Source) -> Result<(), &'static str> {
    if source.window_extent.is_some() {
        return Err("draw-grouping");
    }
    ops_shape(&source.ops)
}

fn ops_shape(ops: &[Op]) -> Result<(), &'static str> {
    if ops.is_empty() {
        return Err("draw-empty");
    }
    let setup_draw = ops
        .last()
        .and_then(|op| {
            let Op::Launch(launch) = op else { return None };
            let draw = launch.draw()?;
            matches!(
                draw.args,
                DrawArgs::Indirect { .. } | DrawArgs::MeshIndirect { .. }
            )
            .then_some(launch)
        })
        .filter(|_| {
            ops[..ops.len() - 1].iter().all(|op| {
                matches!(
                    op,
                    Op::Copy {
                        origin: CopyOrigin::DrawOperand,
                        ..
                    }
                )
            })
        });
    for op in ops {
        match op {
            // Clear::encode uses LOAD plus gated ClearAttachments, never an
            // unconditional load-op clear. Launch::encode gates the actual
            // invocation, including compute and shader storage writes.
            // Partial masks draw through a write mask. The draw is gated and
            // the attachment loads, so unselected channels or bits and a
            // skipped predicate both keep the previous value.
            Op::Clear(_) | Op::ColorMask(_) | Op::StencilMask(_) => {}
            // A barrier has no conditional guest value. Keep its original
            // ordering position even when all body actions are skipped.
            Op::Barrier(_) => {}
            Op::Launch(_) => {
                // Non-late launches own a checked native binding. The caller
                // qualifies each late launch's selected material.
            }
            Op::Copy {
                dst,
                origin: CopyOrigin::DrawOperand,
                ..
            } if setup_draw.is_some_and(|draw| {
                draw.try_visit_buffer_uses(|use_| {
                    if !use_.scope.write
                        && Arc::ptr_eq(&use_.span.buffer, &dst.buffer)
                        && use_.span.offset <= dst.offset
                        && dst.offset + dst.len <= use_.span.offset + use_.span.len
                    {
                        std::ops::ControlFlow::Break(())
                    } else {
                        std::ops::ControlFlow::Continue(())
                    }
                })
                .is_break()
            }) =>
            {
                // Only this invocation can observe the patched range. Encode
                // the transfer normally; conditional rendering gates the draw.
            }
            // Original buffer writes execute via the predicate engine's
            // conditional compute action, not unconditional Vulkan transfers.
            other if crate::predicate::transfer::supported(other) => {}
            other => return Err(unsupported(other)),
        }
    }
    Ok(())
}

fn unsupported(op: &Op) -> &'static str {
    match op {
        Op::Compare(_) => "draw-comparison",
        Op::EventSignal(_) => "draw-event",
        Op::Timestamp(_) | Op::SampleBoundary(..) | Op::SampleReport(..) | Op::SampleReduce(_) => {
            "draw-query"
        }
        Op::Scene(_) => "draw-scene",
        Op::Barrier(_) => "draw-barrier",
        Op::HostRead(_) | Op::HostRaw(_) => "draw-host-visibility",
        Op::TileTransfer(_)
        | Op::Astc(_)
        | Op::ReadBlocks(_)
        | Op::CopyImage(_)
        | Op::Regions(_)
        | Op::ClearTexture(_)
        | Op::Copy { .. }
        | Op::CopyRegions(_)
        | Op::Fill { .. }
        | Op::Image(_)
        | Op::InitializeImage(_) => "draw-transfer",
        Op::Clear(_) | Op::ColorMask(_) | Op::StencilMask(_) | Op::Launch(_) => {
            unreachable!("native actions were admitted")
        }
    }
}

impl crate::PredicateDraw {
    pub(crate) fn with_gpu_gate(self, gate: crate::predicate::Binding) -> Program {
        self.with_gpu_gates(crate::predicate::Gates::Whole(gate))
    }

    pub(crate) fn with_gpu_gates(self, gate: crate::predicate::Gates) -> Program {
        let original = self.original;
        if platform::frame_trace::event_enabled("nvn_predicate_private_setup")
            && matches!(
                original.0.source.ops.first(),
                Some(Op::Copy {
                    origin: crate::commands::CopyOrigin::DrawOperand,
                    ..
                })
            )
        {
            platform::frame_trace::event(
                "nvn_predicate_private_setup",
                format_args!(
                    "body={:x} copies={}",
                    original.lifetime_key().0,
                    original.0.source.ops.len() - 1,
                ),
            );
        }
        let mut gated = Compiled::unencoded(
            original.0.source.clone(),
            original.0.ctx.clone(),
            original
                .0
                .checked
                .load(std::sync::atomic::Ordering::Relaxed),
            Product::Linking(None),
        );
        let product = Arc::get_mut(&mut gated.0).unwrap();
        product._launches = super::LaunchOps::gate(self.launches);
        product.gate = gate;
        product.gate_original = Some(original);
        gated
    }
}
