//! Generated records change addresses and arguments while the draw region owns
//! its pipeline, dynamic declaration and attachment state.
use super::*;
use crate::generated::DrawKind;

impl Draw {
    pub(crate) fn generated_kind(
        &self,
        dynamic_vertex_input: bool,
    ) -> Result<DrawKind, &'static str> {
        let kind = match self.args {
            DrawArgs::Direct { .. } => DrawKind::Direct,
            DrawArgs::Indexed { .. } => DrawKind::Indexed,
            DrawArgs::Mesh { .. } => DrawKind::Mesh,
            _ => return Err("unsupported_args"),
        };
        if !self.vertices.is_empty() && !dynamic_vertex_input {
            return Err("dynamic_stride");
        }
        for (at, (binding, slice)) in self.vertices.iter().enumerate() {
            native_size(slice).ok_or("vertex_bounds")?;
            let input = self.vertex_input.as_ref().ok_or("dynamic_stride")?;
            input.stride(*binding).ok_or("dynamic_stride")?;
            if !input.generated_binding(*binding) {
                return Err("sparse_vertex_binding");
            }
            if self.vertices[..at].iter().any(|(old, _)| old == binding) {
                return Err("duplicate_binding");
            }
        }
        if matches!(kind, DrawKind::Indexed) {
            native_size(&self.index.as_ref().ok_or("index_bounds")?.0).ok_or("index_bounds")?;
        }
        Ok(kind)
    }

    pub(crate) fn same_generated_state(&self, next: &Self, dynamic_vertex_input: bool) -> bool {
        let same_input = !dynamic_vertex_input
            || self
                .vertex_input
                .as_ref()
                .zip(next.vertex_input.as_ref())
                .is_some_and(|(a, b)| a.same_declaration(b));
        let same_view = |a: &Option<TextureView>, b: &Option<TextureView>| match (a, b) {
            (Some(a), Some(b)) => a.same_view(b),
            (None, None) => true,
            _ => false,
        };
        same_input
            && self.area == next.area
            && [
                self.viewport.x,
                self.viewport.y,
                self.viewport.width,
                self.viewport.height,
                self.viewport.min_depth,
                self.viewport.max_depth,
            ]
            .map(f32::to_bits)
                == [
                    next.viewport.x,
                    next.viewport.y,
                    next.viewport.width,
                    next.viewport.height,
                    next.viewport.min_depth,
                    next.viewport.max_depth,
                ]
                .map(f32::to_bits)
            && self.scissor == next.scissor
            && self.raster_values == next.raster_values
            && self.colors.len() == next.colors.len()
            && self
                .colors
                .iter()
                .zip(next.colors.iter())
                .all(|(a, b)| same_view(a, b))
            && same_view(&self.depth, &next.depth)
            && same_view(&self.stencil, &next.stencil)
            && match (&self.rate, &next.rate) {
                (Some(a), Some(b)) => a.same_plan(b),
                (None, None) => true,
                _ => false,
            }
    }

    /// Vertex slices retain the exact guest BindVertexBuffer range. Direct
    /// index slices retain the declared count times index width. Neither guest
    /// contract extends to the rest of the host allocation behind that range.
    pub(crate) fn append_generated_inputs(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        for (binding, slice) in self.vertices.iter() {
            let stride = self
                .vertex_input
                .as_ref()
                .and_then(|input| input.stride(*binding))
                .ok_or(Error::Invalid("generated vertex stride"))?;
            buffer(out, slice, stride)?;
        }
        match self.args {
            DrawArgs::Direct {
                count,
                instances,
                first,
                first_instance,
            } => {
                words(out, [count, instances, first, first_instance]);
            }
            DrawArgs::Indexed {
                count,
                instances,
                first,
                vertex_offset,
                first_instance,
            } => {
                let (slice, kind) = self
                    .index
                    .as_ref()
                    .ok_or(Error::Invalid("generated index buffer"))?;
                buffer(out, slice, kind.as_raw() as u32)?;
                words(
                    out,
                    [
                        count,
                        instances,
                        first,
                        vertex_offset as u32,
                        first_instance,
                    ],
                );
            }
            DrawArgs::Mesh { groups } => words(out, groups),
            _ => return Err(Error::Invalid("unsupported generated draw arguments")),
        }
        Ok(())
    }
}

fn native_size(slice: &PhysicalSlice) -> Option<u32> {
    slice.size().try_into().ok()
}

fn buffer(out: &mut Vec<u8>, slice: &PhysicalSlice, last: u32) -> Result<(), Error> {
    let size = native_size(slice).ok_or(Error::Invalid("generated buffer range"))?;
    out.extend_from_slice(&slice.address().to_ne_bytes());
    words(out, [size, last]);
    Ok(())
}

fn words<const N: usize>(out: &mut Vec<u8>, words: [u32; N]) {
    for word in words {
        out.extend_from_slice(&word.to_ne_bytes());
    }
}
