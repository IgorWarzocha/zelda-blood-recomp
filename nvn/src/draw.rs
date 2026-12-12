use crate::{
    Error, PhysicalSlice, TextureView,
    output::{AttachmentSlot, AttachmentStores},
};
use ash::vk;
use std::sync::Arc;
mod color_targets {
    use crate::TextureView;
    use std::{ops::Deref, sync::Arc};

    type Slots = [Option<TextureView>];

    /// Ordered, immutable attachment slots, including unbound slots.
    #[derive(Clone)]
    pub struct ColorTargets {
        slots: Arc<Slots>,
    }

    impl ColorTargets {
        pub fn new(slots: Vec<Option<TextureView>>) -> Self {
            Self {
                slots: slots.into(),
            }
        }

        pub(crate) fn same_slots_by(
            &self,
            other: &Self,
            mut same: impl FnMut(&Option<TextureView>, &Option<TextureView>) -> bool,
        ) -> bool {
            Arc::ptr_eq(&self.slots, &other.slots)
                || (self.len() == other.len()
                    && self.iter().zip(other.iter()).all(|(a, b)| same(a, b)))
        }
    }

    impl Deref for ColorTargets {
        type Target = Slots;

        fn deref(&self) -> &Self::Target {
            &self.slots
        }
    }
}
mod encode;
mod raster_values;
mod vertex_input;
pub use color_targets::ColorTargets;
pub(crate) use encode::DynamicStateCache;
pub(crate) use raster_values::RasterDeclaration;
pub use raster_values::RasterValues;
pub use vertex_input::VertexInput;
#[derive(Clone)]
pub enum DrawArgs {
    Mesh {
        groups: [u32; 3],
    },
    MeshIndirect {
        source: PhysicalSlice,
    },
    Direct(vk::DrawIndirectCommand),
    Indexed(vk::DrawIndexedIndirectCommand),
    Indirect {
        source: PhysicalSlice,
        indexed: bool,
        count: u32,
        stride: u32,
    },
}
#[derive(Clone, Copy, Default)]
pub(crate) struct AttachmentClears {
    pub(crate) colors: [Option<vk::ClearValue>; 8],
    pub(crate) depth: Option<f32>,
    pub(crate) stencil: Option<u32>,
}

#[derive(Clone)]
pub struct Draw {
    pub rate: Option<crate::RateBinding>,
    pub colors: ColorTargets,
    pub depth: Option<TextureView>,
    pub stencil: Option<TextureView>,
    pub area: vk::Rect2D,
    pub viewport: vk::Viewport,
    pub scissor: vk::Rect2D,
    /// Fresh scalar operands for a guest pipeline's dynamic raster declaration.
    pub raster_values: Option<RasterValues>,
    pub vertices: Arc<[(u32, PhysicalSlice)]>,
    pub vertex_input: Option<Arc<VertexInput>>,
    pub index: Option<(PhysicalSlice, vk::IndexType)>,
    pub args: DrawArgs,
}
/// State that can outlive a draw when continuing or reopening rendering.
/// Vertex streams, argument buffers and raster values belong to the draw.
pub(crate) struct RenderTargets {
    pub rate: Option<crate::RateBinding>,
    pub colors: ColorTargets,
    pub depth: Option<TextureView>,
    pub stencil: Option<TextureView>,
    pub area: vk::Rect2D,
}

impl RenderTargets {
    pub(crate) fn new(draw: &Draw) -> Self {
        Self {
            rate: draw.rate.clone(),
            colors: draw.colors.clone(),
            depth: draw.depth.clone(),
            stencil: draw.stencil.clone(),
            area: draw.area,
        }
    }

    pub(crate) fn same_target(&self, other: &Draw) -> bool {
        let same_view = |x: &Option<TextureView>, y: &Option<TextureView>| {
            x.as_ref().map(TextureView::handle_key) == y.as_ref().map(TextureView::handle_key)
        };
        let same_rate = match (&self.rate, &other.rate) {
            (None, None) => true,
            (Some(x), Some(y)) => x.same_plan(y),
            _ => false,
        };
        same_rate
            && self.area == other.area
            && self.colors.same_slots_by(&other.colors, same_view)
            && same_view(&self.depth, &other.depth)
            && same_view(&self.stencil, &other.stencil)
    }
}

impl Draw {
    pub fn inputs(&self) -> impl Iterator<Item = &PhysicalSlice> {
        self.vertices
            .iter()
            .map(|(_, s)| s)
            .chain(self.index.iter().map(|(s, _)| s))
            .chain(match &self.args {
                DrawArgs::Indirect { source, .. } | DrawArgs::MeshIndirect { source } => {
                    Some(source)
                }
                _ => None,
            })
    }
    pub(crate) fn targets(&self) -> impl Iterator<Item = &TextureView> {
        self.colors
            .iter()
            .flatten()
            .chain(self.depth.iter())
            .chain(self.stencil.iter())
    }
    pub(crate) fn check(&self) -> Result<(), Error> {
        let indexed = matches!(
            &self.args,
            DrawArgs::Indexed(_) | DrawArgs::Indirect { indexed: true, .. }
        );
        if indexed && self.index.is_none() {
            return Err(Error::Invalid("indexed draw without index buffer"));
        }
        if let DrawArgs::Indirect {
            source,
            indexed,
            count,
            stride,
        } = &self.args
        {
            let size = if *indexed { 20 } else { 16 };
            if source.span.offset % 4 != 0
                || *count > 1 && (*stride < size || stride % 4 != 0)
                || *count != 0
                    && (u64::from(count - 1) * u64::from(*stride) + u64::from(size) > source.size())
            {
                return Err(Error::Invalid("indirect draw range"));
            }
        }
        Ok(())
    }
    pub(crate) fn begin(
        &self,
        ctx: &crate::context::Context,
        cmd: vk::CommandBuffer,
        stores: AttachmentStores,
    ) {
        self.begin_with_clears(ctx, cmd, stores, None);
    }

    pub(crate) fn begin_with_clears(
        &self,
        ctx: &crate::context::Context,
        cmd: vk::CommandBuffer,
        stores: AttachmentStores,
        clears: Option<&AttachmentClears>,
    ) {
        let device = &ctx.vk;
        let attachment = |v: &TextureView, slot, clear: Option<vk::ClearValue>| {
            let mut info = vk::RenderingAttachmentInfo::default()
                .image_view(v.0.handle)
                .image_layout(vk::ImageLayout::GENERAL)
                .store_op(stores.op(slot));
            if let Some(value) = clear {
                info = info.load_op(vk::AttachmentLoadOp::CLEAR).clear_value(value);
            } else {
                info = info.load_op(vk::AttachmentLoadOp::LOAD);
            }
            info
        };
        let colors = self
            .colors
            .iter()
            .enumerate()
            .map(|(slot, v)| {
                let clear = clears.and_then(|c| c.colors.get(slot).copied().flatten());
                v.as_ref()
                    .map(|v| attachment(v, AttachmentSlot::Color(slot), clear))
                    .unwrap_or_default()
            })
            .collect::<smallvec::SmallVec<[vk::RenderingAttachmentInfo<'_>; 8]>>();
        let depth_clear = clears.and_then(|c| c.depth).map(|depth| vk::ClearValue {
            depth_stencil: vk::ClearDepthStencilValue { depth, stencil: 0 },
        });
        let stencil_clear = clears
            .and_then(|c| c.stencil)
            .map(|stencil| vk::ClearValue {
                depth_stencil: vk::ClearDepthStencilValue {
                    depth: 0.0,
                    stencil,
                },
            });
        let depth = self
            .depth
            .as_ref()
            .map(|v| attachment(v, AttachmentSlot::Depth, depth_clear));
        let stencil = self
            .stencil
            .as_ref()
            .map(|v| attachment(v, AttachmentSlot::Stencil, stencil_clear));
        let mut info = vk::RenderingInfo::default()
            .layer_count(1)
            .render_area(self.area)
            .color_attachments(&colors);
        let mut rate = self.rate.as_ref().map(|r| r.attachment());
        if let Some(r) = &mut rate {
            info = info.push_next(r);
        }
        if let Some(v) = &depth {
            info = info.depth_attachment(v)
        }
        if let Some(v) = &stencil {
            info = info.stencil_attachment(v)
        }
        unsafe { device.cmd_begin_rendering(cmd, &info) };
    }
}
