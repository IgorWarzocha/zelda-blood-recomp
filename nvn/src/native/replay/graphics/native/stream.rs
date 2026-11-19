//! Close two actual sequential draws under one renderer ownership interval.
use super::*;
use crate::{
    native::{provenance::Command, replay::Range, virtual_pool::Span as Backing},
    record::{AttachedTexture, Body},
};
use vk::{ClosedNativeDrawSegment, NativeDrawRow, NativeDrawSegmentOutcome};

#[derive(Default)]
pub(in crate::native::replay) struct Stream {
    next: Option<(Command, Draw)>,
    additional: usize,
    previews: u64,
    misses: [u64; 8],
    backend_calls: u64,
    pairs: u64,
}

impl Stream {
    pub(super) fn reject(&mut self, reason: Rejection) -> bool {
        self.misses[reason as usize] += 1;
        false
    }

    pub(super) fn has_next(&self) -> bool {
        self.next.is_some()
    }

    pub(in crate::native::replay) fn preview(&mut self, command: Command, body: &Body) {
        self.next = Draw::direct(body)
            .ok()
            .flatten()
            .map(|draw| (command, draw));
        if self.next.is_some() {
            self.previews += 1;
            if self.previews.is_power_of_two() {
                eprintln!(
                    "nvn: ordered draw stream previews={} closed_backend_calls={} recorded_pairs={} rejected_stage_shape_fixed_rate_destination_source_next_close={:?}",
                    self.previews, self.backend_calls, self.pairs, self.misses,
                );
            }
        }
    }

    pub(in crate::native::replay) fn finish(&mut self) -> usize {
        self.next = None;
        std::mem::take(&mut self.additional)
    }
}

#[repr(usize)]
pub(super) enum Rejection {
    Stage,
    Shape,
    Fixed,
    Rate,
    Destination,
    Source,
    Next,
    Close,
}

pub(super) struct FixedProof {
    next: Command,
    draw: Draw,
    mapping: u64,
    sources: ((u64, u64), Vec<u64>),
    spans: Vec<Backing>,
}

impl Executor {
    pub(super) fn draw_pair_fixed_proof(
        &mut self,
        runtime: &Runtime,
        state: &Snapshot,
        draw: &Draw,
        layout: &vertex::Layout,
        readonly: &native_shader::ReadOnlyInputs,
    ) -> Result<Option<FixedProof>, Error> {
        let Some((next, next_draw)) = self.draw_stream.next else {
            return Ok(None);
        };
        if state.condition.is_some()
            || runtime.frame_dump.is_some()
            || self.audit.needs_individual_draws()
            || self.scene_graph_active()
            || self.recording_attention_pending(runtime)
            || self.native_pointer_reads.contains_command((
                next.queue,
                next.submission,
                next.cursor,
            ))
        {
            return Ok(None);
        }
        if !compatible(draw, &next_draw) {
            self.draw_stream.reject(Rejection::Shape);
            return Ok(None);
        }
        self.draw_stream.misses[Rejection::Fixed as usize] += 1;
        let index = if let Some((address, kind)) = draw.index {
            let (_, stride) = super::super::enums::index(kind)?;
            let next_range = Range {
                address,
                size: u64::from(next_draw.count) * stride,
            };
            // An unavailable queued prefix is a row-local witness, even if
            // the complete first range had an admissible immutable source.
            if (stride == 1 && !self.gpu.supports_uint8_indices())
                || runtime.captured_storage_failure(next_range)?.is_some()
            {
                return Ok(None);
            }
            Some((address, u64::from(draw.count) * stride))
        } else {
            None
        };
        let catalog = runtime.pool_catalog()?;
        let mapping = catalog.mapping_generation();
        if !readonly.mapping_matches(mapping) {
            return Ok(None);
        }
        let mut spans = Vec::new();
        let mut resolve = |address, size| -> Result<bool, Error> {
            if address == 0 || size == 0 {
                return Ok(false);
            }
            let Some(span) = catalog
                .probe_range(address, size)?
                .and_then(|resolved| resolved.single_span())
            else {
                return Ok(false);
            };
            if !readonly.disjoint(&span) {
                return Ok(false);
            }
            spans.push(span);
            Ok(true)
        };
        for binding in &layout.bindings {
            if binding.binding == 16 {
                continue;
            }
            let Some(range) = state.vertices.get(binding.binding as usize) else {
                return Ok(None);
            };
            if !resolve(range.address.value(), range.size)? {
                return Ok(None);
            }
        }
        if let Some((address, size)) = index
            && !resolve(address, size)?
        {
            return Ok(None);
        }
        drop(catalog);
        let Some(sources) = runtime.draw_tape_sources(&spans)? else {
            return Ok(None);
        };
        self.draw_stream.misses[Rejection::Fixed as usize] -= 1;
        Ok(Some(FixedProof {
            next,
            draw: next_draw,
            mapping,
            sources,
            spans,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn issue_draw_pair(
        &mut self,
        runtime: &Runtime,
        proof: FixedProof,
        readonly: &native_shader::ReadOnlyInputs,
        packet: &g::DrawPacket<'_>,
        fixed_state: Option<&g::NativeGraphicsState>,
        sources: &[BoundSource],
        first: &[Prepared],
        bindings: &launch_bindings::Bindings,
        images: &g::ImageBindings,
        targets: &[AttachedTexture],
        transients: &mut Vec<u64>,
        primitive: i32,
    ) -> Result<bool, Error> {
        if packet.indirect.is_some()
            || self.queued_input_scope.is_some()
            || self.recording_attention_pending(runtime)
            || !bindings.written.is_empty()
            || packet
                .vertices
                .iter()
                .map(|v| v.buffer)
                .chain(packet.index.iter().map(|i| i.buffer))
                .any(|buffer| self.pools.by_id(buffer).is_some())
        {
            return Ok(self.draw_stream.reject(Rejection::Fixed));
        }
        if !self
            .stream_attachment_spans(runtime, targets)
            .is_ok_and(|v| v.is_some())
        {
            return Ok(self.draw_stream.reject(Rejection::Destination));
        }
        if !proof.current(runtime) || !self.draw_pair_stage_current(runtime, readonly) {
            return Ok(self.draw_stream.reject(Rejection::Source));
        }
        if packet.shading_rate.is_some() && !self.draw_pair_rate_source(runtime, readonly) {
            return Ok(self.draw_stream.reject(Rejection::Rate));
        }
        let Some(second) = self
            .prepare_draw_pair_stages(
                runtime,
                proof.next,
                first,
                sources.iter().map(|bound| bound.serial),
                transients,
            )
            .ok()
            .flatten()
        else {
            return Ok(self.draw_stream.reject(Rejection::Next));
        };
        // Private roots were the only new resources. Close the shared source
        // and destination witnesses again before issue; no late row admission.
        if self.recording_attention_pending(runtime)
            || !proof.current(runtime)
            || !self.draw_pair_stage_current(runtime, readonly)
            || (packet.shading_rate.is_some() && !self.draw_pair_rate_source(runtime, readonly))
            || !self
                .stream_attachment_spans(runtime, targets)
                .is_ok_and(|v| v.is_some())
        {
            return Ok(self.draw_stream.reject(Rejection::Close));
        }
        let mut uses = bindings.uses.clone();
        let mut roots = [0; n::STAGE_COUNT];
        for stage in &second {
            roots[stage.artifact.stage.native_index()] = stage.root;
            // The first row already declared every shared read. Only the
            // second row's independent root/fault arena is a new physical use.
            uses.extend(
                stage
                    .uses
                    .iter()
                    .filter(|usage| usage.buffer == stage.state)
                    .copied(),
            );
        }
        let next = proof.draw;
        let rows = [
            NativeDrawRow {
                roots: bindings.roots,
                count: packet.count,
                instances: packet.instances,
                first: packet.first,
                vertex_offset: packet.vertex_offset,
                first_instance: packet.first_instance,
            },
            NativeDrawRow {
                roots,
                count: next.count,
                instances: next.instances,
                first: next.first,
                vertex_offset: next.base_vertex,
                first_instance: next.first_instance,
            },
        ];
        let segment = ClosedNativeDrawSegment {
            packet,
            rows: &rows,
            uses: &uses,
            state: fixed_state,
            images,
        };
        self.draw_stream.backend_calls += 1;
        let NativeDrawSegmentOutcome::Recorded { position, status } = self
            .gpu
            .draw_native_segment(&segment)
            .map_err(Error::Renderer)?
        else {
            return Ok(false);
        };
        // Never retry either row past this point, including a Vulkan status
        // failure or a failed fault/publication receipt below.
        self.draw_stream.additional = proof.next.cursor
            - self
                .command_cursor
                .expect("generated stream owns original replay cursor")
                .2;
        self.guest_operation_recorded = true;
        self.draw_bakes.cut();
        self.draw_stream.pairs += 1;
        if self.draw_stream.pairs.is_power_of_two() {
            eprintln!(
                "nvn: generated draw pairs={} rows={}; real recorded spans, independent fault verdicts and ordered resident writes",
                self.draw_stream.pairs,
                2 * self.draw_stream.pairs
            );
        }
        status.map_err(Error::Renderer)?;
        if !self
            .gpu
            .recorded()
            .is_some_and(|current| current.same_body(position))
        {
            return Err(Error::Argument.context("generated draw pair lost its recording body"));
        }
        let mut second_packet = *packet;
        second_packet.count = next.count;
        second_packet.instances = next.instances;
        second_packet.first = next.first;
        second_packet.vertex_offset = next.base_vertex;
        second_packet.first_instance = next.first_instance;
        let mut faults = Vec::with_capacity(first.len() + second.len());
        append_faults(&mut faults, first, packet, primitive);
        append_faults(&mut faults, &second, &second_packet, primitive);
        self.record_storage_fault_checks(runtime, &faults)?;
        let original = self.producer_command;
        let original_cursor = self.command_cursor;
        let result = (|| {
            for (stages, command) in [(first, original), (second.as_slice(), Some(proof.next))] {
                self.producer_command = command;
                self.command_cursor =
                    command.map(|command| (command.queue, command.submission, command.cursor));
                self.producer_native_sources = stages
                    .iter()
                    .map(|stage| (stage.artifact.stage, stage.identity))
                    .collect();
                self.textures_written(runtime, targets).map_err(|error| {
                    error.context(format!(
                        "committed generated draw row {:?}",
                        command.map(|command| command.cursor)
                    ))
                })?;
                self.note_draw_recorded(false, packet.pipeline, stages);
                if self.canonical_pause.is_some() {
                    return Err(Error::Argument.context(
                        "generated draw row unexpectedly requested canonical visibility",
                    ));
                }
            }
            Ok(())
        })();
        self.producer_command = original;
        self.command_cursor = original_cursor;
        result?;
        Ok(true)
    }
}

impl FixedProof {
    fn current(&self, runtime: &Runtime) -> bool {
        runtime
            .pool_catalog()
            .is_ok_and(|catalog| catalog.mapping_generation() == self.mapping)
            && runtime
                .draw_tape_sources(&self.spans)
                .is_ok_and(|sources| sources.as_ref() == Some(&self.sources))
    }
}

fn compatible(first: &Draw, next: &Draw) -> bool {
    next.count != 0
        && next.instances <= first.instances
        && first.primitive == next.primitive
        && first.first_instance == next.first_instance
        && first.index == next.index
        && first.base_vertex == next.base_vertex
        && u64::from(next.first) + u64::from(next.count)
            <= u64::from(first.first) + u64::from(first.count)
}

fn append_faults(
    faults: &mut Vec<super::super::super::storage_fault::Check>,
    stages: &[Prepared],
    packet: &g::DrawPacket<'_>,
    primitive: i32,
) {
    let launch = Arc::new(super::super::super::storage_fault::GraphicsLaunch::new(
        packet, primitive, None,
    ));
    faults.extend(stages.iter().map(|stage| {
        let mut fault = stage.fault.clone();
        fault.graphics_launch(launch.clone());
        fault
    }));
}
