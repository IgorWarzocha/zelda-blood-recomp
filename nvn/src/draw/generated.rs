//! Generated records change addresses and arguments while the draw region owns
//! its pipeline, dynamic declaration and attachment state.
use super::*;
use crate::generated::{DrawKind, Field};

impl Draw {
    pub(crate) fn generated_kind(
        &self,
        dynamic_vertex_input: bool,
        caps: &native_vk::graphics::GpuCaps,
    ) -> Result<DrawKind, &'static str> {
        let kind = match &self.args {
            DrawArgs::Direct(_) => DrawKind::Direct,
            DrawArgs::Indexed(_) => DrawKind::Indexed,
            DrawArgs::Mesh { .. } => DrawKind::Mesh,
            DrawArgs::Indirect {
                source,
                indexed,
                count,
                ..
            } => {
                indirect(source, *count, caps)?;
                if *indexed {
                    DrawKind::IndexedIndirect
                } else {
                    DrawKind::Indirect
                }
            }
            DrawArgs::MeshIndirect { source } => {
                indirect(source, 1, caps)?;
                DrawKind::MeshIndirect
            }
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
        if kind.indexed() {
            native_size(&self.index.as_ref().ok_or("index_bounds")?.0).ok_or("index_bounds")?;
        }
        Ok(kind)
    }

    /// Vertex slices retain the exact guest BindVertexBuffer range. Direct
    /// index slices retain the declared count times index width. Neither guest
    /// contract extends to the rest of the host allocation behind that range.
    pub(crate) fn visit_generated_inputs(
        &self,
        mut emit: impl FnMut(Field, &[u8]) -> Result<(), Error>,
    ) -> Result<(), Error> {
        for (binding, slice) in self.vertices.iter() {
            let stride = self
                .vertex_input
                .as_ref()
                .and_then(|input| input.stride(*binding))
                .ok_or(Error::Invalid("generated vertex stride"))?;
            buffer(&mut emit, Field::Vertex, slice, stride)?;
        }
        if matches!(
            self.args,
            DrawArgs::Indexed(_) | DrawArgs::Indirect { indexed: true, .. }
        ) {
            let (slice, kind) = self
                .index
                .as_ref()
                .expect("admitted generated index buffer");
            buffer(&mut emit, Field::Index, slice, kind.as_raw() as u32)?;
        }
        match &self.args {
            DrawArgs::Indirect {
                source,
                count,
                stride,
                ..
            } => {
                emit(Field::Arguments, &source.address().to_ne_bytes())?;
                words(&mut emit, Field::Arguments, &[*stride, *count])?;
            }
            DrawArgs::MeshIndirect { source } => {
                emit(Field::Arguments, &source.address().to_ne_bytes())?;
                words(&mut emit, Field::Arguments, &[12, 1])?;
            }
            args => emit(Field::Arguments, args.native_bytes())?,
        }
        Ok(())
    }
}

impl DrawArgs {
    fn native_bytes(&self) -> &[u8] {
        // These original payloads are the Vulkan ABI, with only initialized
        // 32-bit scalar fields and no padding. No draw words are reconstructed.
        const {
            assert!(std::mem::size_of::<vk::DrawIndirectCommand>() == 16);
        }
        const {
            assert!(std::mem::size_of::<vk::DrawIndexedIndirectCommand>() == 20);
        }
        let (data, len) = match self {
            Self::Direct(args) => (std::ptr::from_ref(args).cast::<u8>(), 16),
            Self::Indexed(args) => (std::ptr::from_ref(args).cast::<u8>(), 20),
            Self::Mesh { groups } => (groups.as_ptr().cast::<u8>(), 12),
            _ => unreachable!("resident indirect operands have their own token"),
        };
        unsafe { std::slice::from_raw_parts(data, len) }
    }
}

fn indirect(
    source: &PhysicalSlice,
    count: u32,
    caps: &native_vk::graphics::GpuCaps,
) -> Result<(), &'static str> {
    if !caps
        .generated_commands
        .is_some_and(|caps| caps.multi_draw_indirect_count)
        || source.address() == 0
        || source.address() % 4 != 0
        || count > caps.limits.max_draw_indirect_count
        || count > 1 && caps.core.multi_draw_indirect == 0
    {
        return Err("unsupported_args");
    }
    Ok(())
}

fn native_size(slice: &PhysicalSlice) -> Option<u32> {
    slice.size().try_into().ok()
}

fn buffer(
    emit: &mut impl FnMut(Field, &[u8]) -> Result<(), Error>,
    field: Field,
    slice: &PhysicalSlice,
    last: u32,
) -> Result<(), Error> {
    // This immutable Draw's generated_kind already admitted the exact range.
    let size = slice.size() as u32;
    emit(field, &slice.address().to_ne_bytes())?;
    words(emit, field, &[size, last])
}

fn words(
    emit: &mut impl FnMut(Field, &[u8]) -> Result<(), Error>,
    field: Field,
    words: &[u32],
) -> Result<(), Error> {
    // Native scalar words have no padding; borrow their initialized bytes.
    emit(field, unsafe {
        std::slice::from_raw_parts(words.as_ptr().cast(), std::mem::size_of_val(words))
    })
}
