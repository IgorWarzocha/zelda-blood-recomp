//! A draw region consumes current compact operands while original launches
//! retain every admitted resource, selected descriptor and completion owner.
use super::*;
use crate::generated::Shape;
use native_vk::graphics::GraphicsHeapSnapshot;
mod identity;
pub(crate) use identity::GeneratedIdentity;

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

    pub(crate) fn immutable_stage_roots(&self) -> &[(u8, crate::ImmutableRoot)] {
        &self.packet.immutable_roots
    }

    pub(crate) fn ordinal_operands(&self) -> &[native_vk::graphics::OrdinalOperand] {
        self.generated_heap()
            .and_then(GraphicsHeapSnapshot::resident_table_operands)
            .unwrap_or_default()
    }

    fn generated_qualification(&self) -> &Result<Shape, &'static str> {
        self.generated.get_or_init(|| {
            let draw = self.draw().ok_or("unsupported_args")?;
            let kind = draw.generated_kind(self.pipeline.0.dynamic_vertex_input)?;
            // RADV emits the restart sentinel from bound index state, not
            // from an EXT DGC index token. A generated index type does not
            // set VGT_MULTI_PRIM_IB_RESET_INDX. Keep the actual native index
            // bind until that state has an independently qualified path.
            if kind == crate::generated::DrawKind::Indexed
                && self
                    .pipeline
                    .0
                    .output
                    .as_ref()
                    .is_some_and(|output| output.primitive_restart)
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
                8 * (u32::BITS - stages.as_raw().leading_zeros())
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

    /// All invocation values may change. Only state not represented by the
    /// generated record is fixed across this executable region.
    pub(crate) fn compatible_generated(&self, next: &Self) -> bool {
        if !Arc::ptr_eq(&self.pipeline.0, &next.pipeline.0)
            || self.attachment_stores() != next.attachment_stores()
        {
            return false;
        }
        let Some((draw, next_draw)) = self.draw().zip(next.draw()) else {
            return false;
        };
        let Some((heap, next_heap)) = self.generated_heap().zip(next.generated_heap()) else {
            return false;
        };
        let Some(shape) = self.generated_shape() else {
            return false;
        };
        draw.same_generated_state(next_draw, self.pipeline.0.dynamic_vertex_input)
            && next.generated_shape() == Some(shape)
            && heap.resident_heap_identity() == next_heap.resident_heap_identity()
    }

    pub(crate) fn append_generated(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        let draw = self
            .draw()
            .ok_or(Error::Invalid("generated non-draw launch"))?;
        let roots = self
            .generated_roots()
            .ok_or(Error::Invalid("generated launch has no heap qualification"))?;
        let push_bytes = self
            .generated_shape()
            .ok_or(Error::Invalid("generated launch shape is not admitted"))?
            .push_bytes as usize;
        let stage_words = (push_bytes - roots.len()) / 8;
        for root in &self.packet.roots[..stage_words] {
            out.extend_from_slice(&root.to_ne_bytes());
        }
        out.extend_from_slice(roots);
        draw.append_generated_inputs(out)
    }

    /// Establish the region's fixed state once. The generated sequence owns
    /// every per-draw root, vertex/index binding and draw command thereafter.
    pub(crate) fn begin_generated(
        &self,
        cmd: vk::CommandBuffer,
        continue_rendering: bool,
        same_resident_heap: bool,
    ) -> Result<(), Error> {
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
                &p.ctx.vk,
                cmd,
                None,
            );
        }
        draw.encode_fixed(&p.ctx, cmd, p.dynamic_vertex_input, None);
        Ok(())
    }
}
