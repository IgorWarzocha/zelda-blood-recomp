//! One recorder and one graphics operation for an admitted, closed draw span.
use super::*;
use crate::gpu::{
    buffer::Buffer,
    game::{
        Recorded,
        buffer_pool::Kind,
        native::{Invocation, NativeBufferUse, NativeRoots},
    },
    generated_commands as dgc,
};

/// Immutable launch parameters and fresh stage roots for one guest draw.
#[derive(Clone, Copy)]
pub struct NativeDrawRow {
    pub roots: NativeRoots,
    pub count: u32,
    pub instances: u32,
    pub first: u32,
    pub vertex_offset: i32,
    pub first_instance: u32,
}

/// A contiguous run admitted by the ordered replay owner. The packet supplies
/// common state; its direct launch fields are ignored. The index binding
/// selects the launch form and must be shared exactly across all rows.
///
/// Keep real source and attachment leases. No reads can intersect another
/// row's writes through physical or canonical aliases, no shader writes
/// except independent private fault slots, and no observation between rows.
/// A shading-rate image, if present, is a common input with the same contract.
/// The producer retains each row's fault context, cursor and write obligations.
pub struct ClosedNativeDrawSegment<'a> {
    pub packet: &'a DrawPacket<'a>,
    pub rows: &'a [NativeDrawRow],
    pub uses: &'a [NativeBufferUse],
    pub state: Option<&'a super::super::NativeGraphicsState>,
    pub images: &'a super::super::ImageBindings,
}

#[derive(Debug)]
pub enum NativeDrawSegmentOutcome {
    /// No constituent was issued. Execute the original draws in order.
    Unsupported,
    /// All rows were recorded by one action. Even a failed status must not
    /// replay them. This recording position proves no GPU completion.
    Recorded {
        position: Recorded,
        status: Result<(), Error>,
    },
}

impl GameRenderer {
    pub fn native_draw_stream_capacity(&self) -> usize {
        if self.operation_profile.is_some()
            || !self.logical.native_graphics.as_ref().is_some_and(|n| {
                !n.diagnostic_gpl
                    && !n.diagnostic_sets
                    && !n.diagnostic_native_gpl
                    && n.heap.properties.max_push_data >= crate::gpu::game::native::NATIVE_HEAP_END
            })
        {
            return 0;
        }
        self.logical
            .generated_commands
            .as_ref()
            .map_or(0, dgc::Device::capacity)
    }

    /// An outer error precedes issue and is not a capability fallback.
    pub fn draw_native_segment(
        &mut self,
        segment: &ClosedNativeDrawSegment<'_>,
    ) -> Result<NativeDrawSegmentOutcome, Error> {
        use NativeDrawSegmentOutcome::{Recorded as Committed, Unsupported};
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let mut packet = *segment.packet;
        let rows = segment.rows;
        if rows.len() < 2
            || rows.len() > self.native_draw_stream_capacity()
            || packet.indirect.is_some()
            || packet.colors.iter().any(|c| c.clear.is_some())
            || packet.depth.is_some_and(|d| d.clear.is_some())
            || !packet.buffers.is_empty()
            || !segment.images.owns(packet.images)
            || rows.iter().any(|r| {
                r.count == 0
                    || r.instances == 0
                    || (r.first_instance != 0 && !self.logical.draw_indirect_first_instance)
            })
        {
            return Ok(Unsupported);
        }
        let pipeline = self
            .graphics
            .pipelines
            .get(&packet.pipeline)
            .ok_or(Error::Missing)?;
        if pipeline.native.is_none()
            || pipeline.mesh
            || !dgc::STAGES.contains(pipeline.stages)
            || !pipeline.stages.contains(vk::ShaderStageFlags::VERTEX)
            || pipeline.bindings.iter().any(|b| {
                !matches!(
                    b.kind,
                    vk::DescriptorType::SAMPLED_IMAGE
                        | vk::DescriptorType::COMBINED_IMAGE_SAMPLER
                        | vk::DescriptorType::SAMPLER
                )
            })
        {
            return Ok(Unsupported);
        }
        let Some(plan) = pipeline.heap.clone() else {
            return Ok(Unsupported);
        };
        let (handle, stages) = (pipeline.handle, pipeline.stages);
        for row in rows {
            if row
                .roots
                .iter()
                .enumerate()
                .any(|(bit, root)| stages.as_raw() & (1 << bit) != 0 && *root == 0)
            {
                return Err(Error::Memory);
            }
        }
        if segment
            .uses
            .iter()
            .any(|u| self.buffers.get(&u.buffer).is_some_and(Buffer::is_imported))
        {
            return Ok(Unsupported);
        }

        // Index/vertex and instance bound checks depend on the last accessed
        // element, not on the first row. Use the real maximal row on each axis.
        let vertex = rows
            .iter()
            .max_by_key(|r| u64::from(r.first) + u64::from(r.count))
            .unwrap();
        let instance = rows
            .iter()
            .max_by_key(|r| u64::from(r.first_instance) + u64::from(r.instances))
            .unwrap();
        packet.first = vertex.first;
        packet.count = vertex.count;
        packet.vertex_offset = vertex.vertex_offset;
        packet.first_instance = instance.first_instance;
        packet.instances = instance.instances;
        let native = Invocation {
            roots: &rows[0].roots,
            buffers: segment.uses,
            state: segment.state,
            images: Some(segment.images),
        };
        self.validate_native_dynamic_state(packet.pipeline, Some(&native))?;
        let preflight::ResolvedDraw {
            colors,
            depth,
            stencil,
            written,
            mut bindings,
            feedback,
            ..
        } = self.preflight_draw(&packet, None, native.images)?;
        if !feedback.is_empty() || bindings.uses().aliases_attachment(&self.graphics, &written) {
            // The queue ledger orders whole VkImage domains. Do not merge a
            // target's writer with shader access even for disjoint mips here.
            return Ok(Unsupported);
        }
        if let Some(rate) = packet.shading_rate {
            if self.logical.shading_rate.is_none() {
                return Ok(Unsupported);
            }
            let source = self.graphics.views.get(&rate.view).ok_or(Error::Missing)?;
            let image = self
                .graphics
                .images
                .get(&source.image)
                .ok_or(Error::Missing)?;
            if written
                .iter()
                .any(|&(id, ..)| self.graphics.images[&id].handle == image.handle)
            {
                // Serial conversion must see each row's actual producer.
                return Ok(Unsupported);
            }
        }
        let mut accesses = bindings.take_accesses();
        accesses.extend(self.native_accesses(native.roots, native.buffers, stages)?);
        let heap = self.heap_recipe_descriptors(
            packet.pipeline,
            &plan,
            || bindings.resolved(),
            bindings.recipe(),
            &[],
            &[],
        )?;
        let mut stream = Recording::prepare(self, handle, stages, rows, packet.index.is_some())?;

        // Establish range retirement and current sparse/publication touches
        // before issuing. No helper here may split this consuming recording.
        self.draw_recording_command()?;
        self.note_buffer_ranges(
            segment
                .uses
                .iter()
                .map(|u| (u.buffer, u.offset, u.size))
                .chain(packet.vertices.iter().map(|v| (v.buffer, v.offset, v.size)))
                .chain(packet.index.iter().map(|i| (i.buffer, i.offset, i.size))),
        )?;
        let shading_rate = self.prepare_shading_rate(&packet)?;
        let result = self.record_draw(
            &packet,
            &colors,
            depth.as_ref(),
            stencil.as_ref(),
            vk::DescriptorSet::null(),
            Some(&heap),
            None,
            shading_rate.as_ref(),
            &[],
            Some(&native),
            accesses,
            Some(&mut stream),
        );
        if let Some(position) = stream.issued {
            self.defer_release(move |_| drop(heap));
            stream.retain(self, shading_rate.is_some());
            let status = result.and_then(|()| {
                if self.is_faulted() {
                    return Err(Error::Device);
                }
                for _ in rows {
                    self.note_draw_target_writes(&packet, &written)?;
                }
                Ok(())
            });
            Ok(Committed { position, status })
        } else {
            // The driver may have already recorded heap binding state, even
            // if query preparation failed before issuing any generated draw.
            self.defer_release(move |_| drop(heap));
            Err(result.err().unwrap_or(Error::Phase))
        }
    }
}

pub(super) struct Recording {
    device: ash::Device,
    program: dgc::Program,
    input: Option<Buffer>,
    indirect: (u64, u64),
    scratch: Option<(u32, Buffer)>,
    preprocess: (u64, u64),
    rows: u64,
    issued: Option<Recorded>,
}

impl Recording {
    fn prepare(
        renderer: &GameRenderer,
        pipeline: vk::Pipeline,
        stages: vk::ShaderStageFlags,
        rows: &[NativeDrawRow],
        indexed: bool,
    ) -> Result<Self, Error> {
        let engine = renderer
            .logical
            .generated_commands
            .as_ref()
            .ok_or(Error::Phase)?;
        let device = &renderer.logical.device;
        let count = u32::try_from(rows.len()).map_err(|_| Error::Memory)?;
        let (program, required) = engine.program(device, pipeline, stages, indexed, count)?;
        let mut stream = Self {
            device: device.clone(),
            program,
            input: None,
            indirect: (0, 0),
            scratch: None,
            preprocess: (0, 0),
            rows: u64::from(count),
            issued: None,
        };
        let stride = dgc::stride(indexed) as usize;
        let mut payload = Vec::with_capacity(rows.len() * stride);
        for row in rows {
            let start = payload.len();
            for root in row.roots {
                payload.extend_from_slice(&root.to_ne_bytes());
            }
            for word in [row.count, row.instances, row.first] {
                payload.extend_from_slice(&word.to_ne_bytes());
            }
            if indexed {
                payload.extend_from_slice(&row.vertex_offset.to_ne_bytes());
            }
            payload.extend_from_slice(&row.first_instance.to_ne_bytes());
            payload.resize(start + stride, 0);
        }
        let size = payload.len() as u64;
        let input = stream
            .input
            .insert(renderer.pooled_buffer(Kind::Snapshot, size)?);
        input.upload(device, 0, &payload)?;
        let address = input.device_address(device);
        if address == 0 || address % 4 != 0 {
            return Err(Error::Memory);
        }
        stream.indirect = (address, size);
        if required.size != 0 {
            if !required.alignment.is_power_of_two() || required.memory_type_bits == 0 {
                return Err(Error::Memory);
            }
            let memory_types = required.memory_type_bits;
            let capacity = required
                .size
                .checked_add(required.alignment - 1)
                .ok_or(Error::Memory)?;
            let scratch = renderer.pooled_buffer(Kind::GeneratedScratch(memory_types), capacity)?;
            let address = scratch.device_address(device);
            stream.scratch = Some((memory_types, scratch));
            if address == 0 {
                return Err(Error::Memory);
            }
            let aligned = address
                .checked_add(required.alignment - 1)
                .ok_or(Error::Memory)?
                & !(required.alignment - 1);
            stream.preprocess = (aligned, required.size);
        }
        Ok(stream)
    }

    pub(super) fn rows(&self) -> u64 {
        self.rows
    }

    pub(super) fn issue(
        &mut self,
        renderer: &mut GameRenderer,
        command: vk::CommandBuffer,
    ) -> Result<(), Error> {
        // All fallible checks finish before the one void Vulkan action. The
        // ordinal is one actual operation (not one operation per guest row).
        renderer.record_operation()?;
        let position = renderer.recorded().expect("generated recording operation");
        let engine = renderer
            .logical
            .generated_commands
            .as_ref()
            .expect("prepared DGC device");
        unsafe { engine.record(command, self.program, self.indirect, self.preprocess) };
        self.issued = Some(position);
        renderer
            .submissions
            .recording
            .as_mut()
            .expect("generated recording body")
            .draw_state
            .invalidate_heap_push_data();
        Ok(())
    }

    fn retain(mut self, renderer: &mut GameRenderer, shading_rate: bool) {
        renderer.defer_buffer_recycle(Kind::Snapshot, self.input.take().expect("generated input"));
        if let Some((memory_types, scratch)) = self.scratch.take() {
            renderer.defer_buffer_recycle(Kind::GeneratedScratch(memory_types), scratch);
        }
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static GROUPS: AtomicU64 = AtomicU64::new(0);
        static ROWS: AtomicU64 = AtomicU64::new(0);
        static RATE_GROUPS: AtomicU64 = AtomicU64::new(0);
        let first_rate_group = shading_rate && RATE_GROUPS.fetch_add(1, Relaxed) == 0;
        let rows = ROWS.fetch_add(self.rows, Relaxed) + self.rows;
        let groups = GROUPS.fetch_add(1, Relaxed) + 1;
        if groups.is_power_of_two() || first_rate_group {
            eprintln!(
                "vk.draw_stream groups={groups} recorded_guest_rows={rows} rate_groups={} last_rows={}",
                RATE_GROUPS.load(Relaxed),
                self.rows
            );
        }
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        debug_assert!(self.issued.is_none() || (self.input.is_none() && self.scratch.is_none()));
        if let Some(input) = self.input.take() {
            input.destroy(&self.device);
        }
        if let Some((_, scratch)) = self.scratch.take() {
            scratch.destroy(&self.device);
        }
    }
}
