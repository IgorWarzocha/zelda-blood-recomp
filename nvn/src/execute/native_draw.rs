//! Ordinary indirect commands consume resident arguments without a generated
//! command preprocess. Retention qualifies the state encoded in the command,
//! never the changing bytes at the indirect argument address.
use super::*;
use crate::{allocation::Buffer, draw::VertexDeclaration, rate::RateIdentity};
use std::sync::Weak;

pub(crate) struct NativeDrawIdentity {
    graphics: Option<Arc<GeneratedIdentity>>,
    descriptors: Descriptors,
    pipeline: Weak<crate::pipeline::Installed>,
    binding: Weak<plan::Binding>,
    roots: crate::operands::FixedRoots,
    viewport: [u32; 6],
    scissor: vk::Rect2D,
    raster: Option<crate::RasterValues>,
    vertex: Option<VertexDeclaration>,
    vertices: Box<[(u32, Operand)]>,
    index: Option<(Operand, vk::IndexType)>,
    argument: Operand,
    action: [u32; 3],
    rate: Option<RateIdentity>,
}

struct Operand {
    buffer: Weak<Buffer>,
    offset: u64,
}

impl Operand {
    fn new(slice: &PhysicalSlice) -> Self {
        Self {
            buffer: Arc::downgrade(&slice.span.buffer),
            offset: slice.span.offset,
        }
    }

    fn matches(&self, slice: &PhysicalSlice) -> bool {
        self.buffer.as_ptr() == Arc::as_ptr(&slice.span.buffer) && self.offset == slice.span.offset
    }
}

impl NativeDrawIdentity {
    pub(crate) fn eligible(launch: &Launch) -> bool {
        !launch.needs_materials()
            && launch.resources.binding().is_some()
            && launch.draw().is_some_and(|draw| {
                matches!(
                    draw.args,
                    crate::DrawArgs::Indirect { .. } | crate::DrawArgs::MeshIndirect { .. }
                )
            })
    }

    pub(crate) fn dynamic_supported(launch: &Launch) -> bool {
        let ctx = &launch.pipeline.0.ctx;
        ctx.generated.is_some()
            && launch
                .generated_shape()
                .is_some_and(|shape| shape.supported(&ctx.renderer))
            && launch.generated_draw_count() < 1 << 24
    }

    pub(crate) fn capture(launch: &Launch) -> Option<Self> {
        if !Self::eligible(launch) {
            return None;
        }
        let draw = launch.draw()?;
        let (argument, action) = arguments(draw)?;
        Some(Self {
            graphics: launch.generated_identity().cloned(),
            descriptors: Descriptors::capture(launch.resources.bound()),
            pipeline: Arc::downgrade(&launch.pipeline.0),
            binding: Arc::downgrade(launch.resources.binding()?),
            roots: crate::operands::FixedRoots::new(&launch.packet.roots),
            viewport: viewport(&draw.viewport),
            scissor: draw.scissor,
            raster: draw.raster_values,
            vertex: launch
                .pipeline
                .0
                .dynamic_vertex_input
                .then(|| draw.vertex_input.as_ref().unwrap().declaration()),
            vertices: draw
                .vertices
                .iter()
                .map(|(binding, slice)| (*binding, Operand::new(slice)))
                .collect(),
            index: draw
                .index
                .as_ref()
                .map(|(slice, kind)| (Operand::new(slice), *kind)),
            argument: Operand::new(argument),
            action,
            rate: draw.rate.as_ref().map(crate::RateBinding::identity),
        })
    }

    pub(crate) fn matches(&self, launch: &Launch) -> bool {
        self.state_matches(launch) && self.operands_match(launch)
    }

    pub(crate) fn compatible_query(&self, launch: &Launch) -> bool {
        self.graphics.as_ref().map_or_else(
            || self.state_matches(launch),
            |state| state.matches_proof(launch),
        )
    }

    pub(crate) fn dynamic_operands(&self, launch: &Launch) -> bool {
        self.graphics
            .as_ref()
            .is_some_and(|state| state.matches_proof(launch))
            && !self.matches(launch)
    }

    pub(crate) fn state_matches(&self, launch: &Launch) -> bool {
        let Some(draw) = launch.draw() else {
            return false;
        };
        self.pipeline.as_ptr() == Arc::as_ptr(&launch.pipeline.0)
            && (launch
                .resources
                .binding()
                .is_some_and(|binding| self.binding.as_ptr() == Arc::as_ptr(binding))
                || self
                    .graphics
                    .as_ref()
                    .is_some_and(|graphics| graphics.matches_proof(launch))
                    && self.descriptors.matches(launch.resources.bound()))
            && self.viewport == viewport(&draw.viewport)
            && self.scissor == draw.scissor
            && self.raster == draw.raster_values
            && match (&self.vertex, &draw.vertex_input) {
                (Some(old), Some(now)) => old.matches(now),
                (None, _) => !launch.pipeline.0.dynamic_vertex_input,
                _ => false,
            }
            && match (&self.rate, &draw.rate) {
                (Some(old), Some(now)) => old.matches(now),
                (None, None) => true,
                _ => false,
            }
    }

    fn operands_match(&self, launch: &Launch) -> bool {
        let Some(draw) = launch.draw() else {
            return false;
        };
        let Some((argument, action)) = arguments(draw) else {
            return false;
        };
        self.roots.matches(&launch.packet.roots)
            && self.action == action
            && self.argument.matches(argument)
            && self.vertices.len() == draw.vertices.len()
            && self
                .vertices
                .iter()
                .zip(draw.vertices.iter())
                .all(|((a, old), (b, now))| a == b && old.matches(now))
            && match (&self.index, &draw.index) {
                (Some((old, a)), Some((now, b))) => a == b && old.matches(now),
                (None, None) => true,
                _ => false,
            }
    }

    pub(crate) fn live(&self) -> bool {
        self.pipeline.strong_count() != 0
            && (self.binding.strong_count() != 0
                || self
                    .graphics
                    .as_ref()
                    .is_some_and(|graphics| graphics.expired() == 0)
                    && self.descriptors.live())
            && self.argument.buffer.strong_count() != 0
            && self
                .vertices
                .iter()
                .all(|(_, operand)| operand.buffer.strong_count() != 0)
            && self
                .index
                .as_ref()
                .is_none_or(|(operand, _)| operand.buffer.strong_count() != 0)
            && self.rate.as_ref().is_none_or(RateIdentity::live)
    }

    pub(crate) fn charges(&self, out: &mut Vec<(usize, u64)>) {
        if let Some(graphics) = &self.graphics {
            graphics.charges(out);
        }
        if let Some(vertex) = &self.vertex {
            out.push(vertex.charge());
        }
        if let Some(rate) = &self.rate {
            rate.charges(out);
        }
    }

    pub(crate) fn bytes(&self) -> u64 {
        std::mem::size_of::<Self>() as u64
            + std::mem::size_of_val(&*self.vertices) as u64
            + self.descriptors.bytes()
            + self.roots.bytes()
    }
}

fn arguments(draw: &crate::Draw) -> Option<(&PhysicalSlice, [u32; 3])> {
    match &draw.args {
        crate::DrawArgs::Indirect {
            source,
            indexed,
            count,
            stride,
        } => Some((source, [u32::from(*indexed), *count, *stride])),
        crate::DrawArgs::MeshIndirect { source } => Some((source, [2, 1, 12])),
        _ => None,
    }
}

fn viewport(v: &vk::Viewport) -> [u32; 6] {
    [v.x, v.y, v.width, v.height, v.min_depth, v.max_depth].map(f32::to_bits)
}

/// Physical descriptor bindings, not the surrounding invocation wrapper.
/// Current image roles are matched by the tape's original image receipt.
enum Descriptors {
    Original(Option<Weak<Bound>>),
    EmptyHeap,
    Resident {
        heap: native_vk::graphics::GraphicsHeapIdentity,
        roots: Box<[u8]>,
    },
}

impl Descriptors {
    fn capture(bound: Option<&Arc<Bound>>) -> Self {
        if let Some(Bound::Heap(binding)) = bound.map(Arc::as_ref) {
            if binding.snapshot.descriptor_free() {
                return Self::EmptyHeap;
            }
            if let (Some(heap), Some(roots)) = (
                binding.snapshot.resident_identity(),
                binding.snapshot.resident_table_roots(),
            ) {
                return Self::Resident {
                    heap,
                    roots: roots.into(),
                };
            }
        }
        Self::Original(bound.map(Arc::downgrade))
    }

    fn matches(&self, bound: Option<&Arc<Bound>>) -> bool {
        match (self, bound) {
            (Self::Original(None), None) => true,
            (Self::Original(Some(old)), Some(now)) => old.as_ptr() == Arc::as_ptr(now),
            (Self::EmptyHeap, Some(now)) => {
                matches!(now.as_ref(), Bound::Heap(binding) if binding.snapshot.descriptor_free())
            }
            (Self::Resident { heap, roots }, Some(now)) => {
                matches!(now.as_ref(), Bound::Heap(binding)
                if heap.matches(&binding.snapshot) && binding.snapshot.resident_table_roots() == Some(&**roots))
            }
            _ => false,
        }
    }

    fn live(&self) -> bool {
        match self {
            Self::Original(owner) => owner.as_ref().is_none_or(|owner| owner.strong_count() != 0),
            Self::EmptyHeap => true,
            Self::Resident { heap, .. } => heap.live(),
        }
    }

    fn bytes(&self) -> u64 {
        match self {
            Self::Resident { roots, .. } => roots.len() as u64,
            _ => 0,
        }
    }
}
