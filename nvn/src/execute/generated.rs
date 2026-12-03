//! A draw region consumes current compact operands while original launches
//! retain every admitted resource, selected descriptor and completion owner.
use super::*;
use crate::generated::Shape;
use native_vk::graphics::GraphicsHeapSnapshot;
mod identity;
pub(crate) use identity::GeneratedIdentity;

pub(crate) struct GeneratedInputs<'a> {
    pub roots: &'a [u64],
    pub immutable: &'a [(u8, crate::ImmutableRoot)],
    pub heap: &'a [u8],
    pub ordinals: &'a [native_vk::graphics::OrdinalOperand],
}

impl Launch {
    fn generated_heap(&self) -> Option<&GraphicsHeapSnapshot> {
        match self.resources.bound()?.as_ref() {
            Bound::Heap(heap)
                if heap.snapshot.resident_heap_identity().is_some()
                    || heap.snapshot.descriptor_free() =>
            {
                Some(&heap.snapshot)
            }
            _ => None,
        }
    }

    fn generated_roots(&self) -> Option<&[u8]> {
        let heap = self.generated_heap()?;
        heap.resident_table_roots()
            .or_else(|| heap.descriptor_free().then_some(&[][..]))
    }

    pub(crate) fn generated_pipeline(&self) -> &Pipeline {
        &self.pipeline
    }

    /// Count-type tokens carry this scalar bound, while their argument words
    /// stay in the original physical slice and are read at draw execution.
    pub(crate) fn generated_draw_count(&self) -> u32 {
        match self.draw().map(|draw| &draw.args) {
            Some(crate::DrawArgs::Indirect { count, .. }) => *count,
            _ => 1,
        }
    }

    fn generated_qualification(&self) -> &Result<Shape, &'static str> {
        self.generated.get_or_init(|| {
            let draw = self.draw().ok_or("unsupported_args")?;
            let kind = draw.generated_kind(
                self.pipeline.0.dynamic_vertex_input,
                &self.pipeline.0.ctx.caps,
            )?;
            // RADV emits the restart sentinel from bound index state, not
            // from an EXT DGC index token. A generated index type does not
            // set VGT_MULTI_PRIM_IB_RESET_INDX. Keep the actual native index
            // bind until that state has an independently qualified path.
            if kind.indexed()
                && self
                    .pipeline
                    .0
                    .output
                    .as_ref()
                    .is_some_and(|output| output.primitive_restart_for(draw))
            {
                return Err("primitive_restart");
            }
            let roots = self.generated_roots().ok_or("resident_heap")?;
            let stages = self.pipeline.0.stages;
            let push_bytes = if roots.is_empty() {
                // The native graphics root ABI uses the eight Vulkan stage
                // bit positions as u64 slots. With no heap-table operands
                // above byte 64, absent trailing stages need no token data.
                // RADV's DGC upload is sized from the installed shader's
                // reached push loads, not the whole logical packet.
                let lanes = stages
                    | if self.packet.rate_palette_push {
                        vk::ShaderStageFlags::COMPUTE
                    } else {
                        vk::ShaderStageFlags::empty()
                    };
                8 * (u32::BITS - lanes.as_raw().leading_zeros())
            } else {
                (64 + roots.len()).try_into().map_err(|_| "push_bounds")?
            };
            Ok(Shape {
                stages,
                push_bytes,
                vertex_bindings: draw.vertices.iter().map(|(binding, _)| *binding).collect(),
                kind,
            })
        })
    }

    pub(crate) fn generated_shape(&self) -> Option<&Shape> {
        self.generated_qualification().as_ref().ok()
    }

    pub(crate) fn generated_decline(&self) -> Option<&'static str> {
        self.generated_qualification().as_ref().err().copied()
    }

    pub(crate) fn generated_inputs(&self) -> Result<GeneratedInputs<'_>, Error> {
        let heap = self
            .generated_heap()
            .ok_or(Error::Invalid("generated launch has no heap qualification"))?;
        let roots = heap.resident_table_roots().unwrap_or_default();
        let push_bytes = self
            .generated_shape()
            .ok_or(Error::Invalid("generated launch shape is not admitted"))?
            .push_bytes as usize;
        Ok(GeneratedInputs {
            roots: &self.packet.roots[..(push_bytes - roots.len()) / 8],
            immutable: &self.packet.immutable_roots,
            heap: roots,
            ordinals: heap.resident_table_operands().unwrap_or_default(),
        })
    }

    /// Establish the region's fixed state once. The generated sequence owns
    /// every per-draw root, vertex/index binding and draw command thereafter.
    pub(crate) fn begin_generated(
        &self,
        cmd: vk::CommandBuffer,
        continue_rendering: bool,
        same_resident_heap: bool,
    ) -> Result<(), Error> {
        self.decline_generated_execution_probe();
        let p = &self.pipeline.0;
        let draw = self
            .draw()
            .ok_or(Error::Invalid("generated non-draw launch"))?;
        let heap = self
            .generated_heap()
            .ok_or(Error::Invalid("generated launch has no resident heap"))?;
        let pipeline = self
            .pipeline
            .executable()?
            .ok_or(Error::Invalid("unresolved generated executable"))?;
        if !continue_rendering && let Some(rate) = &draw.rate {
            rate.convert(cmd);
        }
        unsafe {
            p.ctx.vk.cmd_bind_pipeline(cmd, p.point, pipeline);
            if !heap.descriptor_free() && !heap.bind_resident_heap(cmd, same_resident_heap) {
                return Err(Error::Invalid("generated resident heap was lost"));
            }
        }
        if !continue_rendering {
            draw.begin(&p.ctx, cmd, self.attachment_stores());
        }
        if let Some(declaration) = p.raster_values {
            declaration.encode(
                draw.raster_values
                    .as_ref()
                    .expect("admitted raster parameters"),
                &p.ctx,
                cmd,
                draw.colors.len(),
                None,
            );
        }
        draw.encode_fixed(&p.ctx, cmd, p.dynamic_vertex_input, None);
        Ok(())
    }
}
